"""Toolkits and warm workers from Python."""

import asyncio
import os
import subprocess
import textwrap
import threading
import time

import pytest

import sugarbun

KIT = textwrap.dedent("""
    let n = 0;

    /**
     * Counts from zero.
     * @param step How much to add
     * @tags demo
     */
    export function count(step: number = 1) {
      n += step;
      globalThis.seen = (globalThis.seen ?? 0) + 1;
      console.log("n is", n);
      return { n, seen: globalThis.seen };
    }

    export const spin = () => { for (;;) {} };

    export const boom = function (message: string) { throw new Error(message); };

    /** @allowNet api.sugarbun-test.example */
    export async function probe(host: string) {
      try { await fetch(`https://${host}/`); return "fetched"; } catch (e) { return String(e.message); }
    }

    export async function ask(q: string) {
      try { return { answer: await sugarbun.hostCall("ask", { q }) }; } catch (e) { return { error: e.message }; }
    }

    export function nothing() {}
""")


def alive(pid):
    # ps is available on both supported platforms; /proc exists only on Linux.
    result = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)],
                            capture_output=True, text=True, check=False)
    state = result.stdout.strip()
    return result.returncode == 0 and bool(state) and not state.startswith("Z")


def gone_within(pid, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if not alive(pid):
            return True
        time.sleep(0.02)
    return False


@pytest.fixture
def kit(tmp_path):
    p = tmp_path / "kit.ts"
    p.write_text(KIT)
    return p


def test_inspect_file_and_source(kit):
    i = sugarbun.inspect(kit)
    assert i.ok
    assert [t["name"] for t in i.tools] == ["count", "spin", "boom", "probe", "ask", "nothing"]
    assert i.tools[0]["description"] == "Counts from zero."
    assert i.tools[0]["args_schema"]["properties"]["step"] == {"type": "number", "description": "How much to add"}
    assert "required" not in i.tools[0]["args_schema"]
    assert i.tools[0]["jsdoc_tags"] == [{"name": "param", "text": "step How much to add"},
                                        {"name": "tags", "text": "demo"}]
    assert i.tools[3]["jsdoc_tags"] == [{"name": "allowNet", "text": "api.sugarbun-test.example"}]
    bad = sugarbun.inspect_source("import x from 'lodash';\nexport * from './y.ts';\nexport const f = 1;\n")
    assert not bad.ok
    assert {d.severity for d in bad.diagnostics} == {"error", "warning"}
    assert any(d.message == "'source' contains disallowed external import 'lodash'" for d in bad.diagnostics)
    assert any(d.message == "No exported functions found in source" for d in bad.diagnostics)
    sdk = sugarbun.inspect_source("import { a } from '@host/sdk';\nexport function f() {}", modules=["@host/sdk"])
    assert sdk.ok


def test_inspect_async(kit):
    async def main():
        return await sugarbun.inspect_async(kit), await sugarbun.inspect_source_async("export function f(a) {}", name="t.js")
    i, j = asyncio.run(main())
    assert len(i.tools) == 6 and j.tools[0]["param_names"] == ["a"]


def test_bundle_toolkit_and_run_export(kit, tmp_path):
    a = sugarbun.bundle(kit, toolkit=True)
    assert [t["export_name"] for t in a.tools] == ["count", "spin", "boom", "probe", "ask", "nothing"]
    assert sugarbun.bundle(kit).tools is None
    a.write(tmp_path / "kit.sugar")
    r = sugarbun.run(tmp_path / "kit.sugar", export="count", args={"step": 4})
    assert r.value == {"n": 4, "seen": 1}
    assert "n is 4" in r.stderr
    with pytest.raises(sugarbun.UsageError):
        sugarbun.run(kit, export="count", args={"nope": 1})
    r = asyncio.run(sugarbun.run_async(kit, export="count"))
    assert r.value == {"n": 1, "seen": 1}
    assert sugarbun.run(kit, export="nothing").value is None


def test_bundle_source_needs_no_files():
    a = sugarbun.bundle_source("/** Hi. */\nexport function hi(name: string) { return 'hi ' + name }")
    assert a.tools[0]["description"] == "Hi."
    b = asyncio.run(sugarbun.bundle_source_async("export default () => 1", name="t.js", toolkit=False))
    assert b.tools is None
    with pytest.raises(sugarbun.PrepareError):
        sugarbun.bundle_source("import x from 'lodash';\nexport function f() {}")


def test_worker_reuses_one_process_with_fresh_contexts(kit):
    with sugarbun.Worker.spawn() as w:
        h = w.load(sugarbun.bundle(kit, toolkit=True))
        assert w.hash == h and len(h) == 64
        assert [t["name"] for t in w.tools][:1] == ["count"]
        pid = w.pid
        for _ in range(3):
            r = w.call("count", {"step": 2})
            assert r.value == {"n": 2, "seen": 1}
            assert r.stderr == "n is 2\n"
            assert r.wall_ms > 0
        assert w.pid == pid and alive(pid)
        with pytest.raises(sugarbun.GuestError) as e:
            w.call("boom", {"message": "kaput"})
        assert "kaput" in str(e.value) and e.value.worker_alive
        assert w.alive
    assert gone_within(pid, 3)


def test_worker_bound_to_one_bundle(kit):
    with sugarbun.Worker.spawn() as w:
        w.load(kit)
        w.load(kit)
        with pytest.raises(sugarbun.UsageError) as e:
            w.load_source("export function other() {}")
        assert "bound to bundle" in str(e.value)
        assert w.call("count").value == {"n": 1, "seen": 1}


def test_worker_timeout_kills_it(kit):
    w = sugarbun.Worker.spawn()
    w.load(kit)
    pid = w.pid
    t = time.monotonic()
    with pytest.raises(sugarbun.LimitError) as e:
        w.call("spin", timeout_s=0.4)
    assert time.monotonic() - t < 3
    assert not e.value.worker_alive and not w.alive
    assert gone_within(pid, 3)
    with pytest.raises(sugarbun.SandboxError):
        w.call("count")
    w.close()


def test_worker_net_grants_come_only_from_the_caller(kit):
    denied = "is not a granted host"
    with sugarbun.Worker.spawn() as w:
        w.load(kit)
        # @allowNet is a tag for the host to read; it grants nothing.
        assert denied in w.call("probe", {"host": "api.sugarbun-test.example"}).value
    with sugarbun.Worker.spawn() as w:
        w.load(kit, allow_net=["api.sugarbun-test.example"])
        assert denied not in w.call("probe", {"host": "api.sugarbun-test.example"}).value
        # [] replaces the load-time grant; None keeps it.
        assert denied in w.call("probe", {"host": "api.sugarbun-test.example"}, allow_net=[]).value
        assert denied not in w.call("probe", {"host": "api.sugarbun-test.example"}, allow_net=None).value
        other = w.call("probe", {"host": "x.sugarbun-test.example"}, allow_net=["x.sugarbun-test.example"]).value
        assert denied not in other


def test_worker_host_calls(kit):
    seen = []

    def host(name, payload):
        seen.append((name, payload))
        if payload["q"] == "fail":
            raise PermissionError("not for you")
        return {"echo": payload["q"]}

    with sugarbun.Worker.spawn() as w:
        w.load(kit)
        assert w.call("ask", {"q": "hi"}, host_call=host).value == {"answer": {"echo": "hi"}}
        assert w.call("ask", {"q": "fail"}, host_call=host).value == {"error": "not for you"}
        assert "no host_call handler" in w.call("ask", {"q": "x"}).value["error"]
        assert seen == [("ask", {"q": "hi"}), ("ask", {"q": "fail"})]
        t = time.monotonic()
        with pytest.raises(sugarbun.LimitError):
            w.call("ask", {"q": "slow"}, timeout_s=0.5, host_call=lambda n, p: time.sleep(2))
        assert time.monotonic() - t < 4
        assert not w.alive


def test_worker_virtual_modules(tmp_path):
    src = "import { greet } from '@host/sdk';\nexport function hello(n: string) { return greet(n) }\n"
    sdk = {"@host/sdk": "export const greet = (n: string) => `hi ${n}`;"}
    with sugarbun.Worker.spawn() as w:
        w.load_source(src, modules=sdk)
        assert w.call("hello", {"n": "ada"}).value == "hi ada"
    kit = sugarbun.bundle_source(src, modules=sdk)
    (tmp_path / "kit.sugar").write_bytes(kit.bytes)
    assert sugarbun.run(tmp_path / "kit.sugar", export="hello", args={"n": "bo"}).value == "hi bo"
    with pytest.raises(sugarbun.PrepareError):
        sugarbun.bundle_source(src)


def test_worker_dies_with_its_owner(kit):
    w = sugarbun.Worker.spawn()
    w.load(kit)
    pid = w.pid
    w._proc.kill()
    w._proc.wait()
    assert gone_within(pid, 3)


def test_async_worker(kit):
    async def answer(name, payload):
        await asyncio.sleep(0.01)
        return payload["q"].upper()

    async def main():
        async with await sugarbun.AsyncWorker.spawn() as w:
            await w.load(kit)
            assert (await w.call("ask", {"q": "a"}, host_call=answer)).value == {"answer": "A"}
            assert (await w.call("ask", {"q": "b"}, host_call=lambda n, p: p["q"] * 2)).value == {"answer": "bb"}
            assert (await w.call("nothing")).value is None
            values = [(await w.call("count", {"step": i})).value for i in (1, 2, 3)]
            with pytest.raises(sugarbun.LimitError):
                await w.call("spin", timeout_s=0.3)
            return values, w.alive, w.pid
    values, still_alive, pid = asyncio.run(main())
    assert values == [{"n": 1, "seen": 1}, {"n": 2, "seen": 1}, {"n": 3, "seen": 1}]
    assert not still_alive
    assert gone_within(pid, 3)


def test_cancelling_an_async_call_kills_the_worker(kit):
    async def main():
        w = await sugarbun.AsyncWorker.spawn()
        await w.load(kit)
        task = asyncio.ensure_future(w.call("spin", timeout_s=30))
        await asyncio.sleep(0.3)
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        return w
    w = asyncio.run(main())
    assert not w.alive
    assert gone_within(w.pid, 3)


def test_private_hosts_are_a_per_host_grant_on_load_and_call(kit):
    assert sugarbun._grants(None, None, None, None, None, ["printer.local"]) == {
        "allow_private_hosts": ["printer.local"]
    }
    assert sugarbun._grants(None, None, None, None, None) == {}
    with sugarbun.Worker.spawn() as w:
        w.load(kit, allow_private_hosts=["printer.local"])
        with pytest.raises(sugarbun.UsageError, match="IP literals"):
            w.call("count", {}, allow_private_hosts=["10.0.0.1"])


COUNTER = "let n = 0;\nexport default function ({ step = 1 }) {\n  n += step;\n  return { n };\n}\n"


def test_stateful_worker_keeps_module_state_across_default_export_calls():
    with sugarbun.Worker.spawn(stateful=True) as w:
        assert w.stateful
        w.load_source(COUNTER, name="counter.ts", toolkit=False)
        assert w.tools == []
        assert [w.call(None, {"step": 2}).value for _ in range(3)] == [{"n": 2}, {"n": 4}, {"n": 6}]
        assert w.call(None).value == {"n": 7}
    with sugarbun.Worker.spawn() as w:
        assert not w.stateful
        w.load(sugarbun.bundle_source(COUNTER, name="counter.ts", toolkit=False), toolkit=False)
        assert [w.call(None).value for _ in range(2)] == [{"n": 1}, {"n": 1}]
        with pytest.raises(sugarbun.UsageError):
            w.call("count")


def test_default_export_bundle_needs_toolkit_false(tmp_path):
    entry = tmp_path / "counter.ts"
    entry.write_text(COUNTER)
    with sugarbun.Worker.spawn() as w:
        with pytest.raises(sugarbun.SugarbunError):
            w.call(None)
        w.load(entry, toolkit=False)
        assert w.call(None, {"step": 5}).value == {"n": 5}


def test_async_stateful_worker():
    async def main():
        async with await sugarbun.AsyncWorker.spawn(stateful=True) as w:
            await w.load_source(COUNTER, name="counter.ts", toolkit=False)
            return w.stateful, [(await w.call(None, {"step": i})).value for i in (1, 2, 3)]
    assert asyncio.run(main()) == (True, [{"n": 1}, {"n": 3}, {"n": 6}])


def test_kill_ends_a_call_in_flight():
    w = sugarbun.Worker.spawn(stateful=True)
    w.load_source("export default () => { for (;;) {} }", name="spin.js", toolkit=False)
    errors = []

    def call():
        try:
            w.call(None, timeout_s=30)
        except sugarbun.SugarbunError as e:
            errors.append(e)

    thread = threading.Thread(target=call)
    thread.start()
    time.sleep(0.3)
    t = time.monotonic()
    w.kill()
    thread.join(5)
    assert not thread.is_alive() and time.monotonic() - t < 3
    assert len(errors) == 1 and not w.alive
    with pytest.raises(sugarbun.SandboxError):
        w.call(None)
