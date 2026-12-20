"""Regression tests for publication selection and candidate ancestry (no remote writes)."""
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('select_pypi', ROOT / 'scripts/select-pypi.py')
selector = importlib.util.module_from_spec(spec)
spec.loader.exec_module(selector)


class Distributions(unittest.TestCase):
    def test_stable_and_rc_select_normalized_source_and_exclude_linux(self):
        for cargo, python in [('1.2.3', '1.2.3'), ('0.1.0-rc.1', '0.1.0rc1')]:
            with self.subTest(cargo=cargo), tempfile.TemporaryDirectory() as tmp:
                assets = Path(tmp)
                mac = assets / f'sugarbun-{python}-cp39-abi3-macosx_11_0_arm64.whl'
                linux = assets / f'sugarbun-{python}-cp39-abi3-linux_aarch64.whl'
                source = assets / f'sugarbun-{python}.tar.gz'
                for f in (mac, linux, source):
                    f.touch()
                self.assertEqual(selector.select(assets, cargo, True), [mac, source])
                self.assertEqual(selector.select(assets, cargo, False), [mac])
                source.unlink()
                with self.assertRaises(ValueError):
                    selector.select(assets, cargo, True)

    def test_pypi_rejects_macos_architectures_outside_the_release_matrix(self):
        for arch in ('x86_64', 'universal2'):
            with self.subTest(arch=arch), tempfile.TemporaryDirectory() as tmp:
                assets = Path(tmp)
                (assets / f'sugarbun-0.1.0-cp39-abi3-macosx_15_0_{arch}.whl').touch()
                with self.assertRaisesRegex(ValueError, 'Unvalidated wheel platform'):
                    selector.select(assets, '0.1.0', False)

    def test_wrong_version_and_unvalidated_platform_are_rejected(self):
        for filename in ['sugarbun-0.2.0-cp39-abi3-macosx_11_0_arm64.whl',
                         'sugarbun-0.1.0-cp39-abi3-manylinux_2_39_aarch64.whl']:
            with tempfile.TemporaryDirectory() as tmp:
                (Path(tmp) / filename).touch()
                with self.assertRaises(ValueError):
                    selector.select(Path(tmp), '0.1.0', False)


class Candidate(unittest.TestCase):
    def test_failed_source_check_stops_before_build_or_tests(self):
        with tempfile.TemporaryDirectory() as tmp:
            cargo = Path(tmp) / 'cargo'
            calls = Path(tmp) / 'calls'
            cargo.write_text('#!/bin/sh\nprintf "%s\\n" "$1" >> "$GATE_TEST_CALLS"\n'
                             'test "$1" != clippy || exit 19\n')
            cargo.chmod(0o755)
            env = dict(os.environ, PATH=tmp + os.pathsep + os.environ['PATH'],
                       GATE_TEST_CALLS=str(calls))
            result = subprocess.run([str(ROOT / 'scripts/validate-candidate.sh')],
                                    env=env, capture_output=True)
            self.assertEqual(result.returncode, 19, result.stderr.decode())
            self.assertEqual(calls.read_text().splitlines(), ['fmt', 'clippy'])

    def test_tag_version_candidate_and_main_ancestry_are_all_required(self):
        with tempfile.TemporaryDirectory() as tmp:
            def git(*args):
                return subprocess.check_output(['git', '-C', tmp, *args], text=True).strip()
            git('init', '-q', '-b', 'main')
            git('config', 'user.email', 'test@example.invalid')
            git('config', 'user.name', 'Release gate test')
            git('commit', '-qm', 'base', '--allow-empty')
            main = git('rev-parse', 'HEAD')
            git('update-ref', 'refs/remotes/origin/main', main)
            git('tag', 'v1.2.3')
            def check(candidate, tag='v1.2.3', version='1.2.3'):
                return subprocess.run([str(ROOT / 'scripts/check-release-ref.sh'), candidate, tag, version],
                                      cwd=tmp, capture_output=True).returncode
            self.assertEqual(check(main), 0)
            self.assertNotEqual(check(main, version='1.2.4'), 0)
            self.assertNotEqual(check('main'), 0)
            git('checkout', '-qb', 'unmerged')
            git('commit', '-qm', 'not reviewed', '--allow-empty')
            head = git('rev-parse', 'HEAD')
            git('tag', 'v1.2.4')
            self.assertNotEqual(check(head, 'v1.2.4', '1.2.4'), 0)
            self.assertNotEqual(check(main), 0)  # checkout differs even if old tag is valid


if __name__ == '__main__':
    unittest.main()
