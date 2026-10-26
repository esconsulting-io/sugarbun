import os
import signal
import subprocess
import sys
import textwrap
import threading
import time

import pytest

import sugarbun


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


def test_no_cgroup_fails_closed(tool, monkeypatch):
    p = tool("t.js", "export default () => 1")
    monkeypatch.delenv("SUGARBUN_CGROUP")
    with pytest.raises(sugarbun.SandboxError) as e:
        sugarbun.run(p)
    assert "SUGARBUN_CGROUP" in str(e.value)


def test_gil_is_released_during_run(tool):
    p = tool("t.js", "export default () => { const t = Date.now(); while (Date.now() - t < 400) {} return 1; }")
    ticks = []
    stop = threading.Event()

    def tick():
        while not stop.is_set():
            ticks.append(1)
            time.sleep(0.01)

    th = threading.Thread(target=tick)
    th.start()
    assert sugarbun.run(p).value == 1
    stop.set()
    th.join()
    assert len(ticks) > 10, "another Python thread should run while the tool runs"


def test_keyboard_interrupt_kills_the_run(tool, tmp_path):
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
    leftover = subprocess.run(["pgrep", "-f", "sugarbun --worker"], capture_output=True, text=True).stdout.split()
    mine = [pid for pid in leftover if os.path.exists(f"/proc/{pid}") and open(f"/proc/{pid}/cmdline").read().startswith(os.environ["SUGARBUN_CLI"])]
    assert not mine, f"worker survived the cancel: {mine}"


def test_context_is_off_in_the_default_build():
    if sugarbun._sugarbun.has_context():
        ctx = sugarbun.Context()
        assert ctx.eval("1 + 1") == 2
        assert ctx.eval("globalThis.k = 2; k * 21") == 42
    else:
        with pytest.raises(RuntimeError, match="build feature"):
            sugarbun.Context()
