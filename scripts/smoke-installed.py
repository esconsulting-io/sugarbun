#!/usr/bin/env python3
"""Run with the installed environment's Python, from outside the source checkout."""
import json
import os
from pathlib import Path
import signal
import selectors
import time
import subprocess
import sys
import tempfile

import sugarbun


def run_cli(command, directory, *, text=False):
    try:
        return subprocess.run(command, cwd=directory, capture_output=True, text=text, timeout=30)
    except subprocess.TimeoutExpired as error:
        raise AssertionError(f'Installed CLI did not exit within {error.timeout} seconds: {command}') from None


# A source checkout cannot satisfy this check via SUGARBUN_CLI/PATH overrides.
os.environ.pop('SUGARBUN_CLI', None)
package = Path(sugarbun.__file__).parent
if not ((package / '_bin/sugarbun').is_file()):
    raise AssertionError("Release validation failed: (package / '_bin/sugarbun').is_file()")
if not ((package / '_distribution/LICENSE').is_file()):
    raise AssertionError("Release validation failed: (package / '_distribution/LICENSE').is_file()")
if not ((package / '_distribution/_docs/docs').is_dir()):
    raise AssertionError("Release validation failed: (package / '_distribution/_docs/docs').is_dir()")
if not (sugarbun.Context().eval('1 + 1') == 2):
    raise AssertionError("Release validation failed: sugarbun.Context().eval('1 + 1') == 2")
if not (sugarbun.info()):
    raise AssertionError('Release validation failed: sugarbun.info()')
with tempfile.TemporaryDirectory() as directory:
    command = [sys.executable, '-m', 'sugarbun']
    console = Path(sys.executable).parent / 'sugarbun'
    if not (console.is_file()):
        raise AssertionError('installed console script missing')
    console_result = run_cli([str(console), 'eval', '21 * 2'], directory, text=True)
    if not (console_result.returncode == 0):
        raise AssertionError(console_result.stderr)
    if not (json.loads(console_result.stdout) == 42):
        raise AssertionError('Release validation failed: json.loads(console_result.stdout) == 42')
    result = run_cli(command + ['eval', '21 * 2'], directory, text=True)
    if not (result.returncode == 0):
        raise AssertionError(result.stderr)
    if not (json.loads(result.stdout) == 42):
        raise AssertionError('Release validation failed: json.loads(result.stdout) == 42')
    result = run_cli(command + ['not-a-command'], directory)
    if not (result.returncode == 2):
        raise AssertionError(result)
    # exec makes the Python wrapper disappear: SIGTERM reaches the native CLI.
    proc = subprocess.Popen(command + ['serve'], cwd=directory, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        # The native warm-worker handshake proves exec and signal setup completed.
        deadline = time.monotonic() + 15
        ready = b''
        with selectors.DefaultSelector() as selector:
            selector.register(proc.stdout, selectors.EVENT_READ)
            while b'\n' not in ready:
                remaining = deadline - time.monotonic()
                if remaining <= 0 or not selector.select(remaining):
                    raise AssertionError('native CLI did not become ready')
                chunk = os.read(proc.stdout.fileno(), 4096)
                if not chunk:
                    raise AssertionError('native CLI exited before its ready handshake')
                ready += chunk
        if not ready.startswith(b'{"ready"'):
            raise AssertionError(ready)
        proc.send_signal(signal.SIGTERM)
        proc.communicate(timeout=10)
        if proc.returncode != 128 + signal.SIGTERM:
            raise AssertionError(proc.returncode)
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.communicate(timeout=10)
print('PASS installed API, console/module CLI, usage exit, and ready-worker signal termination')
