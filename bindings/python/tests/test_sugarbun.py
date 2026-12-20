import asyncio
import os
import signal
import subprocess
import sys
import textwrap
import threading
import time

import pytest

import sugarbun


def test_dash_prefixed_eval_source():
    assert sugarbun.Context().eval("-1") == -1

    async def evaluate():
        return await sugarbun.AsyncContext().eval("-2")

    assert asyncio.run(evaluate()) == -2


def test_dash_prefixed_path_with_modules(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    path = tmp_path / "-tool.ts"
    path.write_text("import { n } from 'values'; export function count(): number { return n; }")
    modules = {"values": "export const n = 42;"}
    assert sugarbun.run("-tool.ts", modules=modules, export="count").value == 42
    artifact = sugarbun.bundle("-tool.ts", modules=modules, toolkit=True)
    assert artifact.bytes

    async def prepare_and_run():
        result = await sugarbun.run_async("-tool.ts", modules=modules, export="count")
        artifact = await sugarbun.bundle_async("-tool.ts", modules=modules, toolkit=True)
        return result.value, bool(artifact.bytes)

    assert asyncio.run(prepare_and_run()) == (42, True)
    (tmp_path / "-kit.ts").write_text("export function count(): number { return 42; }")
    assert sugarbun.inspect("-kit.ts").ok
    assert asyncio.run(sugarbun.inspect_async("-kit.ts")).ok


@pytest.fixture
def tool(tmp_path):
    def write(name, body):
        p = tmp_path / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(textwrap.dedent(body))
        return p

    return write


def test_run_returns_parsed_json(tool):
    p = tool("hello.ts", """
        export default function (a: { n: number }) {
          console.log("a log line");
          return { ok: true, n: a.n * 2 };
        }
    """)
    r = sugarbun.run(p, args={"n": 21})
    assert r.value == {"ok": True, "n": 42}
    assert r.json == '{"ok":true,"n":42}'
    assert "a log line" in r.stderr


def test_grants_are_passed(tool, tmp_path, monkeypatch):
    (tmp_path / "notes").mkdir()
    (tmp_path / "notes" / "hello.txt").write_text("hi")
    p = tool("t.ts", """
        export default () => [sugarbun.env.get("PY_TOKEN"), sugarbun.env.get("HOME"), sugarbun.readText(%r)];
    """ % str(tmp_path / "notes" / "hello.txt"))
    monkeypatch.setenv("PY_TOKEN", "tok")
    r = sugarbun.run(p, allow_env=["PY_TOKEN"], allow_read=[tmp_path / "notes"])
    assert r.value == ["tok", None, "hi"]


def test_write_grants_are_passed(tool, tmp_path):
    out = tmp_path / "out"
    out.mkdir()
    p = tool("w.ts", """
        export default (a: { dir: string }) => {
          sugarbun.mkdir(a.dir + "/sub", { recursive: true });
          sugarbun.writeText(a.dir + "/sub/a.txt", "one\\n");
          sugarbun.appendText(a.dir + "/sub/a.txt", "three\\n");
          const n = sugarbun.insertLines(a.dir + "/sub/a.txt", 2, "two");
          sugarbun.rename(a.dir + "/sub/a.txt", a.dir + "/b.txt");
          sugarbun.remove(a.dir + "/sub");
          return n;
        }
    """)
    r = sugarbun.run(p, args={"dir": str(out)}, allow_write=[out], allow_read=[out])
    assert r.value == {"lines": 3}
    assert (out / "b.txt").read_text() == "one\ntwo\nthree\n"
    assert not (out / "sub").exists()
    denied = tool("d.ts", """
        export default (a: { dir: string }) => {
          try { sugarbun.writeText(a.dir + "/x", "x"); return "written"; } catch (e) { return e.name; }
        }
    """)
    assert sugarbun.run(denied, args={"dir": str(out)}).value == "PermissionDenied"
    big = tool("big.ts", """
        export default (a: { dir: string }) => {
          try { sugarbun.writeText(a.dir + "/big", "x".repeat(1024 * 1024 + 1)); return "written"; }
          catch (e) { return e.name; }
        }
    """)
    r = sugarbun.run(big, args={"dir": str(out)}, allow_write=[out], max_write_mb=1, max_body_mb=2)
    assert r.value == "QuotaExceededError"


def test_worker_write_grants_are_per_call(tool, tmp_path):
    out = tmp_path / "out"
    out.mkdir()
    with sugarbun.Worker.spawn() as w:
        w.load_source(
            "export function put(path: string) { sugarbun.writeText(path, 'x', { mode: 'overwrite' }); return 'ok'; }",
            allow_write=[out],
        )
        assert w.call("put", {"path": str(out / "a")}).value == "ok"
        with pytest.raises(sugarbun.GuestError) as e:
            w.call("put", {"path": str(out / "a")}, allow_write=[])
        assert "PermissionDenied" in str(e.value) + e.value.stderr
    assert (out / "a").read_text() == "x"


def test_guest_error(tool):
    p = tool("t.js", "export default () => { throw new TypeError('nope'); }")
    with pytest.raises(sugarbun.GuestError) as e:
        sugarbun.run(p)
    assert e.value.exit_code == 1
    assert "TypeError: nope" in e.value.stderr


def test_limit_error(tool):
    p = tool("t.js", "export default () => { for (;;) {} }")
    t = time.monotonic()
    with pytest.raises(sugarbun.LimitError):
        sugarbun.run(p, timeout_s=0.5)
    assert time.monotonic() - t < 3


def test_prepare_error(tool):
    p = tool("t.ts", "import fs from 'node:fs';\nexport default () => fs;\n")
    with pytest.raises(sugarbun.PrepareError) as e:
        sugarbun.run(p)
    assert "imports node:fs" in e.value.stderr


def test_usage_error(tool):
    p = tool("t.js", "export default () => 1")
    with pytest.raises(sugarbun.UsageError):
        sugarbun.run(p, allow_net=["*.example.com"])
    with pytest.raises(TypeError):
        sugarbun.run(p, allow_net="api.example.com")


def test_bundle_then_run_sugar(tool, tmp_path):
    p = tool("t.ts", "export default () => 'from sugar';")
    a = sugarbun.bundle(p)
    assert a.format == 1
    assert a.engine_target == "javascriptcore"
    assert len(a.hash) == 64
    import hashlib
    assert hashlib.sha256(a.bytes).hexdigest() == a.hash
    out = tmp_path / "t.sugar"
    a.write(out)
    assert sugarbun.run(out).value == "from sugar"


def test_missing_cli(tool, monkeypatch):
    p = tool("t.js", "export default () => 1")
    monkeypatch.delenv("SUGARBUN_CLI", raising=False)
    monkeypatch.setenv("PATH", "/nonexistent")
    if (os.path.dirname(sugarbun.__file__) and os.path.exists(os.path.join(os.path.dirname(sugarbun.__file__), "_bin", "sugarbun"))):
        pytest.skip("this wheel bundles the CLI")
    with pytest.raises(sugarbun.CliNotFoundError):
        sugarbun.run(p)


def test_no_cgroup_falls_back_to_the_watchdog(tool, monkeypatch):
    p = tool("t.js", "export default () => 1")
    hog = tool("hog.js", "export default () => { const k = []; for (;;) k.push(new Array(1 << 16).fill(7)); }")
    if sys.platform == "linux" and os.environ.get("SUGARBUN_CGROUP"):
        assert sugarbun.info()["memory_limit"] == "cgroup"
    monkeypatch.delenv("SUGARBUN_CGROUP", raising=False)
    info = sugarbun.info()
    assert info["memory_limit"] == "watchdog" and info["cgroup"] is None
    assert sugarbun.run(p).value == 1
    with pytest.raises(sugarbun.LimitError):
        sugarbun.run(hog, memory_mb=64, timeout_s=20)
    with sugarbun.Worker.spawn() as w:
        assert w.memory_limit == "watchdog"


def test_gil_is_released_during_run(tool, https_server):
    from http.server import BaseHTTPRequestHandler, HTTPServer
    import ssl

    _, ca = https_server
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(ca.with_name("leaf.pem"), ca.with_name("leaf.key"))

    # The guest cannot finish until another Python thread handles its request.
    # This proves progress during the native wait without assuming a tick rate
    # from the runner's scheduler (or counting work before/after the call).
    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Length", "1")
            self.end_headers()
            self.wfile.write(b"1")

        def log_message(self, *args):
            pass

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        server.timeout = 20
        host = f"localhost:{server.server_port}"
        p = tool("t.js", f"export default async () => Number(await (await fetch('https://{host}/')).text());")
        th = threading.Thread(target=server.handle_request, daemon=True)
        th.start()
        try:
            assert sugarbun.run(p, allow_net=[host], allow_private_net=True, ca_certs=[ca], timeout_s=10).value == 1
        finally:
            th.join(timeout=21)
        assert not th.is_alive(), "the Python request handler did not finish"


def test_keyboard_interrupt_kills_the_run(tool, tmp_path):
    before = _workers()
    p = tool("t.js", "export default () => { for (;;) {} }")
    script = tmp_path / "interrupt.py"
    script.write_text(textwrap.dedent(f"""
        import sugarbun, sys
        try:
            sugarbun.run({str(p)!r}, timeout_s=60)
        except KeyboardInterrupt:
            print("interrupted")
            sys.exit(0)
    """))
    proc = subprocess.Popen([sys.executable, str(script)], stdout=subprocess.PIPE, text=True)
    time.sleep(1.0)
    proc.send_signal(signal.SIGINT)
    out, _ = proc.communicate(timeout=10)
    assert "interrupted" in out
    time.sleep(0.2)
    assert not (_workers() - before), "worker survived the cancel"


def _workers():
    # Match this installation only: other contributors/tests may use a different
    # sugarbun binary on the same machine. ps works on Linux and macOS.
    executable = os.path.realpath(sugarbun._cli(None))
    # Installed wheel paths can exceed the default Linux ps display width.
    out = subprocess.run(["ps", "-ww", "-axo", "pid=,command="], capture_output=True,
                         text=True, check=True).stdout
    workers = set()
    for line in out.splitlines():
        fields = line.strip().split(None, 1)
        if len(fields) == 2:
            command, marker, _ = fields[1].partition(" --worker")
            if marker and os.path.realpath(command) == executable:
                workers.add(fields[0])
    return workers


@pytest.fixture(scope="module")
def https_server(tmp_path_factory):
    """bench/https_server.py on a free port, with its throwaway CA."""
    import socket
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    certs = tmp_path_factory.mktemp("certs")
    server = os.path.join(os.path.dirname(__file__), "..", "..", "..", "bench", "https_server.py")
    proc = subprocess.Popen([sys.executable, server, "--cert", str(certs), "--port", str(port)], stdout=subprocess.PIPE, text=True)
    proc.stdout.readline()
    yield port, certs / "ca.pem"
    proc.terminate()
    proc.wait()


def test_context_eval_runs_in_a_sandboxed_worker(monkeypatch):
    monkeypatch.setenv("PY_CTX_TOKEN", "t")
    ctx = sugarbun.Context(allow_env=["PY_CTX_TOKEN"], timeout_s=0.5)
    assert ctx.eval("1 + 1") == 2
    assert ctx.eval("Promise.resolve([sugarbun.env.get('PY_CTX_TOKEN'), sugarbun.env.get('HOME')])") == ["t", None]
    # Nothing carries over: each eval is a fresh worker.
    ctx.eval("globalThis.k = 1; 1")
    assert ctx.eval("typeof k") == "undefined"
    # The caps apply: a spin is killed instead of hanging the caller.
    with pytest.raises(sugarbun.LimitError):
        ctx.eval("for (;;) {}")
    with pytest.raises(sugarbun.GuestError):
        ctx.eval("throw new Error('nope')")


def test_context_fetch_goes_through_the_parent(https_server):
    port, ca = https_server
    ctx = sugarbun.Context(allow_net=[f"localhost:{port}"], allow_private_net=True, ca_certs=[ca])
    code = f"fetch('https://localhost:{port}/json').then(r => r.json())"
    assert ctx.eval(code) == {"items": [1, 2, 3], "ok": True}
    with pytest.raises(sugarbun.GuestError, match="is not a granted host"):
        sugarbun.Context(ca_certs=[ca]).eval(code)


def test_run_with_ca_certs(tool, https_server):
    port, ca = https_server
    p = tool("t.ts", "export default async (a: { u: string }) => (await fetch(a.u)).status;")
    r = sugarbun.run(p, args={"u": f"https://localhost:{port}/json"}, allow_net=[f"localhost:{port}"], allow_private_net=True, ca_certs=[ca])
    assert r.value == 200


def test_private_access_is_per_host_on_run_and_context(tool, https_server):
    port, ca = https_server
    host = f"localhost:{port}"
    code = f"fetch('https://{host}/json').then(r => r.status)"
    assert sugarbun.Context(allow_net=[host], allow_private_hosts=["localhost"], ca_certs=[ca]).eval(code) == 200
    with pytest.raises(sugarbun.GuestError, match="loopback"):
        sugarbun.Context(allow_net=[host], allow_private_hosts=["printer.local"], ca_certs=[ca]).eval(code)
    p = tool("t.ts", "export default async (a: { u: string }) => (await fetch(a.u)).status;")
    r = sugarbun.run(p, args={"u": f"https://{host}/json"}, allow_net=[host], allow_private_hosts=["LOCALHOST."], ca_certs=[ca])
    assert r.value == 200
    with pytest.raises(sugarbun.UsageError, match="IP literals"):
        sugarbun.run(p, allow_net=[host], allow_private_hosts=["127.0.0.1"])


def test_async_run_and_eval(tool):
    p = tool("t.ts", "export default async (a: { n: number }) => a.n + 1;")

    async def main():
        r = await sugarbun.run_async(p, args={"n": 41})
        actx = sugarbun.AsyncContext()
        v = await actx.eval("Promise.resolve('async')")
        r2 = await actx.run(p, args={"n": 1})
        return r.value, v, r2.value

    assert asyncio.run(main()) == (42, "async", 2)


def test_async_fan_out_is_concurrent():
    actx = sugarbun.AsyncContext()

    async def main():
        t = time.monotonic()
        values = await asyncio.gather(*(actx.eval(f"new Promise(r => setTimeout(() => r({i}), 500))") for i in range(8)))
        return values, time.monotonic() - t

    values, elapsed = asyncio.run(main())
    assert values == list(range(8))
    assert elapsed < 8 * 0.5, f"8 evals of 0.5 s each took {elapsed:.2f} s; they did not overlap"


def test_async_errors_map_to_exceptions(tool):
    p = tool("t.ts", "import fs from 'node:fs';\nexport default () => fs;\n")
    with pytest.raises(sugarbun.PrepareError):
        asyncio.run(sugarbun.run_async(p))
    with pytest.raises(sugarbun.LimitError):
        asyncio.run(sugarbun.AsyncContext(timeout_s=0.3).eval("for(;;){}"))


def test_cancelling_the_task_kills_the_worker():
    before = _workers()
    actx = sugarbun.AsyncContext(timeout_s=60)

    async def main():
        task = asyncio.ensure_future(actx.eval("for (;;) {}"))
        try:
            deadline = time.monotonic() + 10
            while not (_workers() - before):
                if task.done():
                    task.result()  # Surface a startup error instead of hiding it.
                    pytest.fail("the infinite guest exited before cancellation")
                assert time.monotonic() < deadline, "the worker never became observable"
                await asyncio.sleep(0.05)
            # Measure cancellation after observed startup, not after an assumed
            # one-second startup delay on a shared hosted runner.
            t = time.monotonic()
            task.cancel()
            with pytest.raises(asyncio.CancelledError):
                await task
            assert time.monotonic() - t < 5
        finally:
            if not task.done():
                task.cancel()
                with pytest.raises(asyncio.CancelledError):
                    await task

    asyncio.run(main())
    time.sleep(0.2)
    assert not (_workers() - before), "the worker survived cancellation"


def test_wait_for_timeout_cancels_too():
    before = _workers()

    async def main():
        with pytest.raises(asyncio.TimeoutError):
            await asyncio.wait_for(sugarbun.AsyncContext(timeout_s=60).eval("for (;;) {}"), 0.8)

    asyncio.run(main())
    time.sleep(0.2)
    assert not (_workers() - before)


FLOOD = 'for(;;) console.log("x".repeat(1<<20))'
_CAP = 1 << 20


def test_output_caps_sync():
    with pytest.raises(sugarbun.LimitError) as e:
        sugarbun.Context(timeout_s=3).eval(FLOOD)
    assert len(e.value.stderr) <= _CAP + sugarbun._sugarbun.SLACK
    assert "bytes of stderr truncated]" in e.value.stderr
    with pytest.raises(sugarbun.LimitError, match="500-byte cap"):
        sugarbun.Context(max_stdout_bytes=500).eval("'x'.repeat(1000)")
    assert sugarbun.Context(max_stdout_bytes=5000).eval("'x'.repeat(1000)") == "x" * 1000
    with pytest.raises(ValueError):
        sugarbun.Context(max_stdout_bytes=1)


def test_output_caps_async():
    async def main():
        with pytest.raises(sugarbun.LimitError) as e:
            await sugarbun.AsyncContext(timeout_s=3).eval(FLOOD)
        assert len(e.value.stderr) <= _CAP + sugarbun._sugarbun.SLACK
        with pytest.raises(sugarbun.LimitError, match="500-byte cap"):
            await sugarbun.AsyncContext(max_stdout_bytes=500).eval("'x'.repeat(1000)")
        assert await sugarbun.AsyncContext(max_stdout_bytes=5000).eval("'x'.repeat(1000)") == "x" * 1000
        r = await sugarbun.AsyncContext(max_stderr_bytes=2000).eval("(() => { for (let i = 0; i < 20000; i++) console.log('line ' + i); return 'done'; })()")
        assert r == "done"

    asyncio.run(main())


@pytest.mark.parametrize("mode", ["sync", "async"])
def test_stderr_flood_keeps_python_memory_bounded(tmp_path, mode):
    # Uncapped, this flood held ~1.1 GiB of stderr and 2.3 GiB of RSS in the host.
    script = tmp_path / "flood.py"
    script.write_text(textwrap.dedent(f"""
        import asyncio, resource, sugarbun
        try:
            if {mode!r} == "sync":
                sugarbun.Context(timeout_s=5).eval({FLOOD!r})
            else:
                asyncio.run(sugarbun.AsyncContext(timeout_s=5).eval({FLOOD!r}))
        except sugarbun.LimitError as e:
            print(len(e.stderr), resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
    """))
    out = subprocess.run([sys.executable, str(script)], capture_output=True, text=True, timeout=60)
    assert out.returncode == 0, out.stderr
    stderr_len, maxrss = map(int, out.stdout.split())
    # getrusage reports bytes on Darwin and KiB on Linux.
    maxrss_bytes = maxrss if sys.platform == "darwin" else maxrss * 1024
    assert stderr_len <= _CAP + sugarbun._sugarbun.SLACK
    assert maxrss_bytes < 300 * 1024 * 1024, f"Python peaked at {maxrss_bytes // (1024 * 1024)} MiB"


def test_bundle_never_runs_npm(tool, tmp_path):
    (tmp_path / "package.json").write_text('{"name":"t","dependencies":{"left-pad":"1.3.0"}}')
    p = tool("t.ts", "export default () => 1;")
    with pytest.raises(sugarbun.PrepareError) as e:
        sugarbun.bundle(p)
    assert "does not install packages" in e.value.stderr
    assert not (tmp_path / "node_modules").exists()


def test_max_body_mb_is_passed_and_checked():
    big = "fetch('https://example.com/', { method: 'POST', body: new Uint8Array(1536 * 1024) }).catch(e => e.message)"
    assert "the cap is 1048576" in sugarbun.Context().eval(big)
    assert "is not a granted host" in sugarbun.Context(max_body_mb=2).eval(big)
    with pytest.raises(sugarbun.UsageError) as e:
        sugarbun.Context(max_body_mb=0).eval("1")
    assert "--max-body-mb" in e.value.stderr
