#!/usr/bin/env python3
"""Run with the installed environment's Python, from outside the source checkout."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile

import sugarbun

# A source checkout cannot satisfy this check via SUGARBUN_CLI/PATH overrides.
os.environ.pop('SUGARBUN_CLI', None)
package = Path(sugarbun.__file__).parent
assert (package / '_bin/sugarbun').is_file()
assert (package / '_distribution/LICENSE').is_file()
assert (package / '_distribution/_docs/docs').is_dir()
assert sugarbun.Context().eval('1 + 1') == 2
assert sugarbun.info()
with tempfile.TemporaryDirectory() as directory:
    command = [sys.executable, '-m', 'sugarbun']
    console = Path(sys.executable).parent / 'sugarbun'
    assert console.is_file(), 'installed console script missing'
    console_result = subprocess.run([str(console), 'eval', '21 * 2'], cwd=directory, capture_output=True, text=True)
    assert console_result.returncode == 0, console_result.stderr
    assert json.loads(console_result.stdout) == 42
    result = subprocess.run(command + ['eval', '21 * 2'], cwd=directory, capture_output=True, text=True)
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == 42
    result = subprocess.run(command + ['not-a-command'], cwd=directory, capture_output=True)
    assert result.returncode == 2, result
    # exec makes the Python wrapper disappear: SIGTERM reaches the native CLI.
    proc = subprocess.Popen(command + ['eval', 'while (true) {}'], cwd=directory,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    import time
    time.sleep(0.3)
    proc.send_signal(signal.SIGTERM)
    proc.communicate(timeout=10)
    assert proc.returncode in (-signal.SIGTERM, 128 + signal.SIGTERM), proc.returncode
print('PASS installed API, CLI module, usage exit, and signal termination')
