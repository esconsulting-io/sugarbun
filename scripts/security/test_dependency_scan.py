"""Scanner fail-closed regressions; does not call the network."""
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("scan", Path(__file__).parents[1] / "check-dependencies.py")
scan = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scan)


class InventoryTests(unittest.TestCase):
    def inventory(self, name, contents):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "-q", directory], check=True)
            (root / name).write_text(contents)
            subprocess.run(["git", "add", name], cwd=root, check=True)
            return scan.inventory(root)

    def test_cargo_registry_and_local_are_distinguished(self):
        packages, _, local = self.inventory("Cargo.lock", '''version = 4
[[package]]
name = "local"
version = "1.0.0"
[[package]]
name = "url"
version = "2.5.9"
source = "registry+https://github.com/rust-lang/crates.io-index"
''')
        self.assertEqual(packages[0]["name"], "url")
        self.assertEqual(local[0]["name"], "local")

    def test_unknown_source_is_not_silently_excluded(self):
        with self.assertRaisesRegex(ValueError, "unsupported Cargo source"):
            self.inventory("Cargo.lock", '''version = 4
[[package]]
name = "unreviewed"
version = "1.0.0"
source = "git+https://example.com/lib"
''')

    def test_npm_alias_uses_real_name(self):
        packages, _, _ = self.inventory("package-lock.json", '''{"lockfileVersion":3,"packages":{
"":{},"node_modules/alias":{"name":"real-package","version":"1.2.3","resolved":"https://registry.npmjs.org/real-package/-/real-package-1.2.3.tgz"}}}''')
        self.assertEqual(packages[0]["name"], "real-package")

    def test_python_registry(self):
        packages, _, _ = self.inventory("uv.lock", '''version = 1
[[package]]
name = "opentelemetry-api"
version = "1.45.3"
source = { registry = "https://pypi.org/simple" }
''')
        self.assertEqual(packages[0]["ecosystem"], "PyPI")

    def test_incomplete_osv_response_fails(self):
        from io import BytesIO
        with patch.object(scan.urllib.request, "urlopen", side_effect=lambda *a, **k: BytesIO(b'{"results":[]}')), patch.object(scan.time, "sleep"):
            with self.assertRaisesRegex(ValueError, "incomplete"):
                scan.query([{"ecosystem": "npm", "name": "test", "version": "1"}])


class GateTests(unittest.TestCase):
    def run_gate(self, response=None, error=None):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "report.json"
            package = {"ecosystem": "crates.io", "name": "url", "version": "2.5.8", "files": ["Cargo.lock"]}
            with patch.object(scan.sys, "argv", ["scan", "--output", str(report)]), patch.object(scan, "inventory", return_value=([package], ["Cargo.lock"], [])), patch.object(scan, "query", return_value=response, side_effect=error):
                status = scan.main()
            return status, json.loads(report.read_text())

    def test_advisory_match_blocks_gate_and_preserves_identity(self):
        status, report = self.run_gate(response=[{"vulns": [{"id": "RUSTSEC-2026-0592"}]}])
        self.assertEqual(status, 1)
        self.assertEqual(report["status"], "vulnerable")
        self.assertEqual(report["matches"][0]["files"], ["Cargo.lock"])

    def test_network_failure_is_not_a_clean_scan(self):
        status, report = self.run_gate(error=OSError("service unavailable"))
        self.assertEqual(status, 1)
        self.assertEqual(report["status"], "error")
        self.assertIn("service unavailable", report["error"])


if __name__ == "__main__":
    unittest.main()
