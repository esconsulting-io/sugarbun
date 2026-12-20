import json
import os
import subprocess
import sys

import pytest


@pytest.mark.parametrize("method", ["bundle", "bundle_async", "bundle_source", "bundle_source_async"])
def test_virtual_module_unicode_is_independent_of_locale(tmp_path, method):
    script = r'''
import asyncio
import json
from pathlib import Path
import sys
import sugarbun

assert sys.flags.utf8_mode == 0
method = sys.argv[1]
directory = Path(sys.argv[2])
source = "import { word } from 'words'; export default () => word;"
word = 'caf\u00e9'
modules = {'words': "export const word = '" + word + "';"}
if 'source' in method:
    target = source
else:
    target = directory / 'main.ts'
    target.write_text(source, encoding='utf-8')
artifact = getattr(sugarbun, method)(target, modules=modules, toolkit=False)
if method.endswith('_async'):
    artifact = asyncio.run(artifact)
path = directory / 'module.sugar'
artifact.write(path)
result = sugarbun.run(path).value
assert result == word
print(json.dumps({'word': result}, ensure_ascii=True))
'''
    env = dict(os.environ, LC_ALL="C", PYTHONUTF8="0", PYTHONCOERCECLOCALE="0")
    result = subprocess.run(
        [sys.executable, "-c", script, method, str(tmp_path)],
        env=env, capture_output=True, text=True, timeout=15,
    )
    assert result.returncode == 0, result.stderr
    assert json.loads(result.stdout) == {"word": "caf\u00e9"}
