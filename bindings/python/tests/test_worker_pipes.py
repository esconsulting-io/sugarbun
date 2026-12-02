"""Warm Python workers reap their process and close every pipe they own."""
import threading
import time

import pytest
import sugarbun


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
