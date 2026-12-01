#!/usr/bin/env python3
"""Inspect built archives; fail on incomplete licenses, docs, CLI or version tags."""
import json
from pathlib import Path
import sys
import tarfile
import zipfile

from packaging.utils import parse_sdist_filename, parse_wheel_filename


def inspect(path):
    if path.suffix == '.whl':
        _, version, _, tags = parse_wheel_filename(path.name)
        assert all('manylinux' not in t.platform and 'musllinux' not in t.platform for t in tags), 'external JSC cannot use a portable Linux tag'
        with zipfile.ZipFile(path) as archive:
            names = archive.namelist()
            required = ['sugarbun/_bin/sugarbun', 'sugarbun/__main__.py',
                        'sugarbun/_distribution/LICENSE', 'sugarbun/_distribution/THIRD-PARTY-NOTICES.txt',
                        'sugarbun/_distribution/sbom.cdx.json', 'sugarbun/_distribution/_docs/README.md']
            for name in required:
                assert name in names, name
            assert any(n.endswith('.dist-info/entry_points.txt') for n in names)
            metadata = archive.read(next(n for n in names if n.endswith('.dist-info/METADATA'))).decode()
            assert f'Version: {version}' in metadata and 'Project-URL:' in metadata and 'Description-Content-Type: text/markdown' in metadata
            assert any('.dist-info/licenses/' in n and n.endswith('LICENSE') for n in names)
            sbom = json.loads(archive.read('sugarbun/_distribution/sbom.cdx.json'))
            validate_bom(sbom)
            assert archive.getinfo('sugarbun/_bin/sugarbun').external_attr >> 16 & 0o111, 'CLI must be executable'
    elif path.name.endswith('.tar.gz'):
        with tarfile.open(path) as archive:
            names = archive.getnames()
            roots = {n.split('/')[0] for n in names}
            assert len(roots) == 1
            root = roots.pop()
            relative = {n[len(root)+1:] for n in names}
            if 'pyproject.toml' in relative:
                _, version = parse_sdist_filename(path.name)
                assert root == f'sugarbun-{version}'
                for required in ['LICENSE', 'Cargo.lock', 'rust-toolchain.toml', 'bindings/python/sugarbun_build_backend.py',
                                 'crates/sugarbun-cli/src/main.rs', 'scripts/distribution.py', 'licenses/upstream-index.json', 'docs/architecture.md']:
                    assert required in relative, required
                assert not any('/_bin/' in n or '/target/' in n for n in names), 'source archive must not contain local binaries'
            else:
                for required in ['LICENSE', 'THIRD-PARTY-NOTICES.txt', 'sbom.cdx.json', 'README.md', 'docs/architecture.md']:
                    assert required in relative, required
                validate_bom(json.load(archive.extractfile(root + '/sbom.cdx.json')))
                assert 'sugarbun' in relative or 'libsugarbun.so' in relative
    else:
        raise AssertionError('Expected .whl or .tar.gz: ' + str(path))
    print('PASS', path.name)


def validate_bom(bom):
    components = {c['name'] for c in bom['components']}
    assert {'sugarbun', 'sugarbun-cli', 'web-streams-polyfill', 'JavaScriptCore'} <= components, components
    assert bom['metadata']['component']['hashes'][0]['alg'] == 'SHA-256', 'copied CLI digest missing'


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('usage: check-distributions.py ARCHIVE...')
    for arg in sys.argv[1:]:
        inspect(Path(arg))
