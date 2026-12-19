#!/usr/bin/env python3
"""Regression checks for documentation-gate failure modes; stdlib only."""
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]

def module(filename):
    spec = importlib.util.spec_from_file_location(filename, ROOT/'scripts'/filename)
    loaded = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(loaded)
    return loaded

class DocumentationGateTests(unittest.TestCase):
    def test_html_destinations_share_existing_link_checks(self):
        check = module('check-docs.py')
        with tempfile.TemporaryDirectory() as directory:
            check.ROOT = Path(directory)
            for name in ('README.md','CONTRIBUTING.md','SECURITY.md','CHANGELOG.md'):
                (check.ROOT/name).write_text('# Document\n')
            (check.ROOT/'image one.png').touch()
            (check.ROOT/'image-two.png').touch()
            (check.ROOT/'README.md').write_text('''# Document
<a href="SECURITY.md#document">Security</a>
<picture><source srcset="image%20one.png 1x, image-two.png 2x">
<img src="image%20one.png" alt="Example"></picture>
<img src="https://example.com/remote.png">
<img src="//example.com/remote.png">
<source srcset="data:image/png;base64,AAAA 1x, image-two.png 2x">
<!-- <img src="commented-out.png"> -->
```html
<img src="example-only.png">
```
''')
            check.static_checks(links_only=True)
            (check.ROOT/'SECURITY.md').write_text('# Renamed\n')
            with self.assertRaisesRegex(AssertionError, 'missing anchor SECURITY.md#document'):
                check.static_checks(links_only=True)

    def test_missing_responsive_assets_fail_source_and_extracted_checks(self):
        check = module('check-docs.py')
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            check.ROOT = root
            for name in ('README.md','CONTRIBUTING.md','SECURITY.md','CHANGELOG.md'):
                (root/name).write_text('# Document\n')
            # Supply the unrelated source-only contracts; reference generation
            # is exercised separately, so avoid requiring a binding fixture here.
            for name in ('crates/sugarbun-cli/src/main.rs', 'docs/reference/cli-usage.txt',
                         'examples/docs/embed.c', 'docs/types/sugarbun.d.ts'):
                target = root/name
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes((ROOT/name).read_bytes())
            (root/'docs/reference/c-abi.md').write_text('```c\n'+(root/'examples/docs/embed.c').read_text()+'```\n')
            assets = root/'docs/assets'; assets.mkdir()
            names = ('light.png', 'mobile.png', 'dark.png', 'dark-2x.png')
            for name in names:
                (assets/name).touch()
            (root/'README.md').write_text('''<picture>
<source media="(max-width: 600px)" srcset="docs/assets/mobile.png">
<source media="(prefers-color-scheme: dark)" srcset="docs/assets/dark.png 1x, docs/assets/dark-2x.png 2x">
<img src="docs/assets/light.png" alt="Example">
</picture>
''')
            with patch.object(check.subprocess, 'run'):
                check.static_checks()
            command = [sys.executable, str(ROOT/'scripts/check-docs.py'), '--docs-root', str(root), '--links-only']
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)
            for name in names:
                with self.subTest(asset=name):
                    (assets/name).unlink()
                    diagnostic = 'missing docs/assets/'+name
                    with patch.object(check.subprocess, 'run'):
                        with self.assertRaisesRegex(AssertionError, diagnostic):
                            check.static_checks()
                    result = subprocess.run(command, capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(diagnostic, result.stderr)
                    self.assertNotIn('PASS', result.stdout)
                    (assets/name).touch()

    def test_a_code_example_cannot_supply_a_link_anchor(self):
        check = module('check-docs.py')
        text = '<a id="real-anchor"></a>\n\n```html\n<a id="example-only"></a>\n```\n'
        self.assertEqual(check.anchors(text), {'real-anchor'})

    def test_optimized_python_cannot_report_a_pass(self):
        result = subprocess.run([sys.executable, '-O', str(ROOT/'scripts/check-docs.py')], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('no checks were passed', result.stderr)
        self.assertNotIn('PASS', result.stdout)

    def test_percent_encoded_filename_hash_is_not_a_fragment_separator(self):
        check = module('check-docs.py')
        with tempfile.TemporaryDirectory() as directory:
            check.ROOT = Path(directory)
            for name in ('README.md', 'CONTRIBUTING.md', 'SECURITY.md', 'CHANGELOG.md'):
                (check.ROOT / name).write_text('# Document\n')
            (check.ROOT / 'release#notes.md').write_text('# Update\n')
            (check.ROOT / 'README.md').write_text('[Notes](release%23notes.md#%75pdate)\n')
            check.static_checks(links_only=True)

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
