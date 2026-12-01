#!/usr/bin/env python3
"""Regression checks for documentation-gate failure modes; stdlib only."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]

def module(filename):
    spec = importlib.util.spec_from_file_location(filename, ROOT/'scripts'/filename)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded

class DocumentationGateTests(unittest.TestCase):
    def test_optimized_python_cannot_report_a_pass(self):
        result = subprocess.run([sys.executable, '-O', str(ROOT/'scripts/check-docs.py')], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('no checks were passed', result.stderr)
        self.assertNotIn('PASS', result.stdout)

    def test_broken_archive_link_fails(self):
        check = module('check-docs.py')
        with tempfile.TemporaryDirectory() as directory:
            check.ROOT = Path(directory)
            for name in ('README.md','CONTRIBUTING.md','SECURITY.md','CHANGELOG.md'):
                (check.ROOT/name).write_text('# Document\n')
            (check.ROOT/'README.md').write_text('[missing](docs/no-such-file.md)\n')
            with self.assertRaisesRegex(AssertionError, 'missing docs/no-such-file.md'):
                check.static_checks(links_only=True)

    def test_nested_wheel_docs_are_not_excluded_by_install_path(self):
        check = module('check-docs.py')
        with tempfile.TemporaryDirectory() as directory:
            check.ROOT = Path(directory)/'.venv/lib/sugarbun/_distribution/_docs'
            check.ROOT.mkdir(parents=True)
            for name in ('README.md','CONTRIBUTING.md','SECURITY.md','CHANGELOG.md'):
                (check.ROOT/name).write_text('# Document\n')
            (check.ROOT/'docs').mkdir()
            (check.ROOT/'docs/guide.md').write_text('[missing](absent.md)\n')
            with self.assertRaisesRegex(AssertionError, 'missing absent.md'):
                check.static_checks(links_only=True)

    def test_missing_canonical_snippet_has_a_diagnostic(self):
        check = module('check-docs.py')
        with tempfile.TemporaryDirectory() as directory:
            page = Path(directory)/'guide.md'; page.write_text('# Guide\n')
            with self.assertRaisesRegex(AssertionError, 'missing fenced ts example'):
                check.first_block(page, 'ts')

    def test_missing_export_inventory_has_a_diagnostic(self):
        reference = module('generate-python-reference.py')
        with tempfile.TemporaryDirectory() as directory:
            reference.SOURCE = Path(directory)/'api.py'
            reference.SOURCE.write_text('def hello(): pass\n')
            with self.assertRaisesRegex(SystemExit, 'expected exactly one top-level literal __all__'):
                reference.generate()

if __name__ == '__main__':
    unittest.main()
