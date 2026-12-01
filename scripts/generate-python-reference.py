#!/usr/bin/env python3
"""Generate public Python signatures/fields/docstrings without importing native code."""
import ast
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'bindings/python/python/sugarbun/__init__.py'
OUTPUT = ROOT / 'docs/reference/python.md'

def generate():
    module = ast.parse(SOURCE.read_text())
    public_lists = [n.value for n in module.body
                    if isinstance(n, ast.Assign) and any(isinstance(t, ast.Name) and t.id == '__all__' for t in n.targets)]
    if len(public_lists) != 1:
        raise SystemExit(f'{SOURCE}: expected exactly one top-level literal __all__ list')
    try:
        names = ast.literal_eval(public_lists[0])
    except (ValueError, TypeError) as error:
        raise SystemExit(f'{SOURCE}: __all__ must be a literal list of public names') from error
    if not isinstance(names, list) or not all(isinstance(name, str) for name in names):
        raise SystemExit(f'{SOURCE}: __all__ must be a list of strings')
    nodes = {n.name: n for n in module.body if isinstance(n, (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef))}
    lines = ['# Python API reference', '',
             'Generated from the public Python module by `scripts/generate-python-reference.py`.',
             'Do not edit signatures here; regenerate after changing the API.', '',
             'Use matching CLI and binding revisions. `PathLike` means string or os.PathLike;',
             'grants are iterables of strings/paths, and results crossing the guest boundary are JSON.',
             'Async forms preserve synchronous argument/result semantics except that calls must be awaited.',
             '`Context.eval` returns the decoded value; run returns RunResult; Worker.call returns CallResult.',
             'AsyncContext inherits Context configuration. AsyncWorker.spawn is awaited and supports async with.',
             'Workers expose pid, memory_limit, stateful and alive; close/kill invalidate the worker.',
             'Grant overrides replace individual categories; None inherits and an empty list revokes.',
             'See [Python tutorial](../guides/python.md), [worker lifecycle](../guides/workers.md),',
             '[callback deadlines](../guides/host-calls.md) and [CLI exit categories](cli.md).', '',
             'SugarbunError has exit_code and stderr. GuestError/UsageError/PrepareError/LimitError/SandboxError',
             'map to exit codes 1/2/3/4/5; CliNotFoundError is a separate FileNotFoundError.',
             'Inspection.ok is false when error diagnostics exist; inspection does not always raise for exit 3.', '']
    def signature(n):
        prefix = 'async def' if isinstance(n, ast.AsyncFunctionDef) else 'def'
        return f'{prefix} {n.name}({ast.unparse(n.args)})' + (f' -> {ast.unparse(n.returns)}' if n.returns else '')
    for name in names:
        lines += [f'## {name}', '']
        n = nodes.get(name)
        if n is None:
            lines += ['The binding version string supplied by the compiled extension.', '']; continue
        if isinstance(n, ast.ClassDef):
            bases = ', '.join(ast.unparse(b) for b in n.bases)
            lines += ['```python', f'class {name}' + (f'({bases})' if bases else ''), '```', '']
        else:
            lines += ['```python', signature(n), '```', '']
        doc = ast.get_docstring(n)
        if doc: lines += [doc, '']
        if not isinstance(n, ast.ClassDef): continue
        for i, child in enumerate(n.body):
            if isinstance(child, ast.AnnAssign):
                lines += ['```python', ast.unparse(child), '```', '']
                if i+1 < len(n.body) and isinstance(n.body[i+1], ast.Expr) and isinstance(n.body[i+1].value, ast.Constant) and isinstance(n.body[i+1].value.value, str):
                    lines += [n.body[i+1].value.value, '']
            if isinstance(child, (ast.FunctionDef, ast.AsyncFunctionDef)) and (not child.name.startswith('_') or child.name == '__init__' and name not in ('Worker', 'AsyncWorker')):
                lines += [f'### {name}.{child.name}', '', '```python', signature(child), '```', '']
                doc = ast.get_docstring(child)
                if doc: lines += [doc, '']
    return '\n'.join(lines).rstrip()+'\n'

if __name__ == '__main__':
    text = generate()
    if '--check' in sys.argv:
        if not OUTPUT.exists() or OUTPUT.read_text() != text:
            raise SystemExit('Python reference is stale: run python3 scripts/generate-python-reference.py')
    else: OUTPUT.write_text(text)
