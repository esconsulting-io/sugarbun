"""Release regressions that don't require a Rust build or an NDK download."""
import hashlib
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import zipfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class BootstrapTests(unittest.TestCase):
    def run_resolver(self, base, corrupt=False):
        payload = b'mock pinned zip'
        digest = hashlib.sha256(payload).hexdigest()
        shell = '''set -euo pipefail
source "$1/scripts/android-bootstrap.sh"
NDK_SHA256="$2"
curl() { local o; while [ $# -gt 0 ]; do [ "$1" = -o ] && o="$2"; shift; done; printf 'mock pinned zip' > "$o"; }
unzip() {
 mkdir -p "$5/android-ndk-r27b/toolchains/llvm/prebuilt/linux-x86_64/bin"
 touch "$5/android-ndk-r27b/toolchains/llvm/prebuilt/linux-x86_64/bin/clang"
 chmod +x "$5/android-ndk-r27b/toolchains/llvm/prebuilt/linux-x86_64/bin/clang"
 printf "Pkg.Revision = 27.1.12297006\\n" > "$5/android-ndk-r27b/source.properties"
}
resolve_ndk
'''
        env = dict(os.environ, SUGARBUN_ANDROID_CACHE=str(base))
        env.pop('SUGARBUN_ANDROID_NDK', None)
        env.pop('ANDROID_NDK_HOME', None)
        return subprocess.run(['bash', '-c', shell, 'test', str(ROOT), '0'*64 if corrupt else digest], env=env, capture_output=True, text=True)

    def test_cold_and_warm_stdout_contains_only_path(self):
        with tempfile.TemporaryDirectory() as base:
            expected = str(Path(base) / 'android-ndk-r27b') + '\n'
            cold = self.run_resolver(base)
            self.assertEqual(cold.returncode, 0, cold.stderr)
            self.assertEqual(cold.stdout, expected)
            self.assertIn('downloading', cold.stderr)
            warm = self.run_resolver(base)
            self.assertEqual(warm.stdout, expected)
            self.assertNotIn('downloading', warm.stderr)

    def test_corrupt_archive_never_extracted(self):
        with tempfile.TemporaryDirectory() as base:
            result = self.run_resolver(base, corrupt=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
            self.assertIn('SHA-256 mismatch', result.stderr)
            self.assertFalse((Path(base) / 'android-ndk-r27b').exists())

    def test_cached_ndk_revision_must_match_provenance(self):
        with tempfile.TemporaryDirectory() as base:
            self.assertEqual(self.run_resolver(base).returncode, 0)
            (Path(base) / 'android-ndk-r27b/source.properties').write_text('Pkg.Revision = 28.0.0\n')
            result = self.run_resolver(base)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
            self.assertIn('expected NDK 27.1.12297006', result.stderr)

    def test_android_public_packaging_fails(self):
        with tempfile.TemporaryDirectory() as base:
            env = dict(os.environ)
            env.pop('SUGARBUN_ANDROID_INTERNAL', None)
            result = subprocess.run(['bash', str(ROOT/'scripts/package-android.sh'), base, '0.1.0', 'aarch64-linux-android', base], env=env, capture_output=True)
            self.assertEqual(result.returncode, 2)

    def test_source_manifest_excludes_local_secret(self):
        spec = importlib.util.spec_from_file_location('distribution', ROOT / 'scripts/distribution.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.NamedTemporaryFile(dir=ROOT / 'bindings/python', prefix='untracked-secret-', suffix='.txt') as secret:
            secret.write(b'must never be packaged')
            secret.flush()
            with tempfile.TemporaryDirectory() as destination:
                module.copy_sources(destination)
                self.assertFalse((Path(destination) / Path(secret.name).relative_to(ROOT)).exists())
                self.assertTrue((Path(destination) / 'bindings/python/src/lib.rs').is_file())
                self.assertTrue((Path(destination) / 'SOURCE-FILES.json').is_file())
                module.ROOT = Path(destination)
                with tempfile.TemporaryDirectory() as repacked:
                    module.copy_sources(repacked)
                    self.assertTrue((Path(repacked) / 'bindings/python/src/lib.rs').is_file())
                    self.assertFalse((Path(repacked) / Path(secret.name).relative_to(ROOT)).exists())

    def test_failed_download_does_not_poison_cache(self):
        with tempfile.TemporaryDirectory() as base:
            digest = hashlib.sha256(b'mock pinned zip').hexdigest()
            shell = 'source "$1/scripts/android-bootstrap.sh"; curl() { local o; while [ $# -gt 0 ]; do [ "$1" = -o ] && o="$2"; shift; done; printf partial > "$o"; return 22; }; download_verified url "$2/input.zip" "$3"'
            failed = subprocess.run(['bash', '-c', shell, 'test', str(ROOT), base, digest], capture_output=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse((Path(base) / 'input.zip').exists())
            self.assertEqual(list(Path(base).iterdir()), [])
            shell = 'source "$1/scripts/android-bootstrap.sh"; curl() { local o; while [ $# -gt 0 ]; do [ "$1" = -o ] && o="$2"; shift; done; printf "mock pinned zip" > "$o"; }; download_verified url "$2/input.zip" "$3"'
            retry = subprocess.run(['bash', '-c', shell, 'test', str(ROOT), base, digest], capture_output=True)
            self.assertEqual(retry.returncode, 0, retry.stderr)
            self.assertEqual((Path(base) / 'input.zip').read_bytes(), b'mock pinned zip')

    def test_optimized_python_cannot_skip_archive_gate(self):
        with tempfile.TemporaryDirectory() as base:
            wheel = Path(base) / 'sugarbun-0.1.0rc1-cp39-abi3-macosx_15_0_arm64.whl'
            with zipfile.ZipFile(wheel, 'w'):
                pass
            result = subprocess.run([sys.executable, '-O', str(ROOT / 'scripts/check-distributions.py'), str(wheel)], capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(b'sugarbun/_bin/sugarbun', result.stderr)

    def test_pep440_rc_and_stable(self):
        from packaging.version import Version
        self.assertEqual(str(Version('0.1.0-rc.1')), '0.1.0rc1')
        self.assertEqual(str(Version('1.2.3')), '1.2.3')


if __name__ == '__main__':
    unittest.main()
