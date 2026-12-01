"""Deadlines bound scheduling, while host side effects require cooperation."""
import asyncio
import threading
import time

import pytest
import sugarbun

SOURCE = """
export async function ask() {
  try { return await sugarbun.hostCall('operation', {}); }
  catch (e) { return String(e); }
}
export async function eight() {
  return await Promise.all(Array.from({length:8}, () => sugarbun.hostCall('operation', {})));
}
"""


def test_sync_timeout_does_not_wait_for_or_rollback_host_effects():
    entered, release, finished = threading.Event(), threading.Event(), threading.Event()
    effects = []
    def callback(name, payload):
        entered.set()
        release.wait(5)
        effects.append('committed')
        finished.set()
        return 'late'
    try:
        with sugarbun.Worker.spawn() as worker:
            worker.load_source(SOURCE)
            started = time.monotonic()
            with pytest.raises(sugarbun.LimitError):
                worker.call('ask', timeout_s=0.15, host_call=callback)
            assert time.monotonic() - started < 1.5
            assert entered.is_set()
            assert effects == []
            assert not worker.alive
    finally:
        release.set()
        assert finished.wait(2)
    assert effects == ['committed']  # no false promise of transactional rollback


def test_global_callback_saturation_has_no_queue_and_recovers():
    release = threading.Event()
    lock = threading.Lock()
    entered, finished = [], []
    def blocked(name, payload):
        with lock:
            entered.append(name)
        release.wait(5)
        with lock:
            finished.append(name)
        return 1
    try:
        with sugarbun.Worker.spawn() as worker:
            worker.load_source(SOURCE)
            with pytest.raises(sugarbun.LimitError):
                worker.call('eight', timeout_s=0.3, host_call=blocked)
        assert len(entered) == 8
        with sugarbun.Worker.spawn() as other:
            other.load_source(SOURCE)
            for _ in range(20):
                value = other.call('ask', host_call=blocked).value
                assert 'capacity exhausted' in value
            assert len(entered) == 8
            release.set()
            deadline = time.monotonic() + 2
            while len(finished) < 8 and time.monotonic() < deadline:
                time.sleep(0.01)
            assert len(finished) == 8
            assert other.call('ask', host_call=lambda n, p: 'recovered').value == 'recovered'
    finally:
        release.set()


def test_async_and_sync_callbacks_leave_event_loop_responsive():
    async def run():
        cancelled = asyncio.Event()
        async def async_callback(name, payload):
            try:
                await asyncio.sleep(10)
            finally:
                cancelled.set()
        async with await sugarbun.AsyncWorker.spawn() as worker:
            await worker.load_source(SOURCE)
            started = time.monotonic()
            with pytest.raises(sugarbun.LimitError):
                await worker.call('ask', timeout_s=0.15, host_call=async_callback)
            assert time.monotonic() - started < 1.5
            await asyncio.wait_for(cancelled.wait(), 1)
        release, entered = threading.Event(), threading.Event()
        def blocking(name, payload):
            entered.set()
            release.wait(5)
        try:
            async with await sugarbun.AsyncWorker.spawn() as worker:
                await worker.load_source(SOURCE)
                started = time.monotonic()
                with pytest.raises(sugarbun.LimitError):
                    await worker.call('ask', timeout_s=0.15, host_call=blocking)
                assert time.monotonic() - started < 1.5
                assert entered.is_set()
        finally:
            release.set()
    asyncio.run(run())


def test_oversized_callback_answer_is_rejected():
    with sugarbun.Worker.spawn() as worker:
        worker.load_source(SOURCE)
        result = worker.call('ask', host_call=lambda n, p: 'x' * (2 << 20)).value
        assert 'max_body_mb' in result


@pytest.mark.parametrize('ending', ['close', 'timeout', 'kill', 'exited', 'finalize'])
def test_sync_worker_reaps_and_closes_owned_pipes(ending):
    import gc
    import warnings

    with warnings.catch_warnings(record=True) as captured:
        warnings.simplefilter('always')
        worker = sugarbun.Worker.spawn()
        proc = worker._proc
        try:
            worker.load_source('export function spin() { while (true) {} }')
            if ending == 'timeout':
                with pytest.raises(sugarbun.LimitError):
                    worker.call('spin', timeout_s=0.1)
                worker.close()
            elif ending == 'kill':
                worker.kill()
            elif ending == 'close':
                worker.close()
            elif ending == 'exited':
                proc.kill()
                proc.wait()
                worker.close()
            else:
                del worker
                gc.collect()
            assert proc.poll() is not None
            assert proc.stdin.closed
            assert proc.stdout.closed
            assert proc.stderr.closed
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
            for stream in (proc.stdin, proc.stdout, proc.stderr):
                stream.close()
        del proc
        gc.collect()
    assert not captured


def test_sync_kill_releases_concurrent_reader_and_closes_pipes():
    entered = threading.Event()
    errors = []
    with sugarbun.Worker.spawn() as worker:
        worker.load_source("""
            export async function spin() {
                await sugarbun.hostCall('started', {});
                while (true) {}
            }
        """)
        def call():
            try:
                worker.call('spin', host_call=lambda n, p: entered.set())
            except BaseException as error:
                errors.append(error)
        thread = threading.Thread(target=call, daemon=True)
        thread.start()
        assert entered.wait(2)
        started = time.monotonic()
        worker.kill()
        thread.join(2)
        assert time.monotonic() - started < 2
        assert not thread.is_alive()
        assert len(errors) == 1 and isinstance(errors[0], sugarbun.SandboxError)
        assert all(stream.closed for stream in
                   (worker._proc.stdin, worker._proc.stdout, worker._proc.stderr))


def test_sync_worker_finalizer_during_interpreter_shutdown():
    import subprocess
    import sys

    result = subprocess.run(
        [sys.executable, '-W', 'always', '-c',
         'import sugarbun; worker = sugarbun.Worker.spawn()'],
        capture_output=True, text=True, timeout=10,
    )
    assert result.returncode == 0, result.stderr
    assert not result.stderr


@pytest.mark.parametrize('suppress_cancellation', [False, True])
def test_async_permits_follow_actual_task_completion(monkeypatch, suppress_cancellation):
    """Control task ordering without replacing the real scheduler lifecycle."""
    import gc
    import types
    import warnings

    slots = threading.BoundedSemaphore(8)
    monkeypatch.setattr(sugarbun, '_HOST_SLOTS', slots)

    async def run():
        for _ in range(8):
            entered, release, cancelled = asyncio.Event(), asyncio.Event(), asyncio.Event()
            async def callback():
                entered.set()
                try:
                    await asyncio.sleep(100)
                except asyncio.CancelledError:
                    cancelled.set()
                    if suppress_cancellation:
                        await release.wait()
                    else:
                        raise

            def controlled_launch(handler, hc, complete, active, max_bytes, schedule=None):
                assert slots.acquire(False)
                assert schedule(callback(), hc, complete)

            class Input:
                def write(self, data):
                    pass
                async def drain(self):
                    pass

            class Output:
                count = 0
                async def readline(self):
                    self.count += 1
                    if self.count == 1:
                        return b'{"host_call":{"id":1,"name":"x","payload":{}}}\n'
                    if suppress_cancellation:
                        await entered.wait()
                    else:
                        await asyncio.sleep(0)  # created, but not yet stepped
                    return b'{"ok":true,"value":null,"stderr":"","wall_ms":0}\n'

            monkeypatch.setattr(sugarbun, '_launch_host', controlled_launch)
            proc = types.SimpleNamespace(stdin=Input(), stdout=Output(), returncode=0)
            worker = sugarbun.AsyncWorker(proc, {'worker_pid': 123})
            with warnings.catch_warnings(record=True) as captured:
                warnings.simplefilter('always')
                await worker._ask({'op': 'call'})
                await asyncio.sleep(0)
                if suppress_cancellation:
                    await cancelled.wait()
                    available = 0
                    while slots.acquire(False):
                        available += 1
                    assert available == 7
                    for _ in range(available):
                        slots.release()
                    release.set()
                else:
                    assert not entered.is_set()
                for _ in range(3):
                    await asyncio.sleep(0)
                gc.collect()
            assert not captured
            available = 0
            while slots.acquire(False):
                available += 1
            assert available == 8
            for _ in range(available):
                slots.release()
    asyncio.run(run())


def test_python_ingestion_rejects_oversize_before_encoding_or_launch():
    oversized = 'x' * ((8 << 20) + 1)
    with pytest.raises(ValueError, match='8 MiB'):
        sugarbun.bundle_source(oversized, cli='/does/not/exist')
    with pytest.raises(ValueError, match='8 MiB'):
        sugarbun._load_source_request(oversized, 'tool.ts', {}, None)
    with pytest.raises(ValueError, match='1024'):
        sugarbun._load_source_request('export default 1', 'tool.ts', {}, {str(i): '' for i in range(1025)})
