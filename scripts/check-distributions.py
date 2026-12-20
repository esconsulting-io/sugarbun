#!/usr/bin/env python3
"""Inspect built archives; fail on incomplete licenses, docs, CLI or version tags."""
import json
import hashlib
from email.parser import BytesParser
from pathlib import Path
import sys
import tarfile
import zipfile

from packaging.utils import canonicalize_name, parse_sdist_filename, parse_wheel_filename


def inspect(path):
    if path.suffix == '.whl':
        name, version, _, tags = parse_wheel_filename(path.name)
        if name != 'sugarbun':
            raise AssertionError(f'Expected a sugarbun wheel: {path.name}')
        if not (all('manylinux' not in t.platform and 'musllinux' not in t.platform for t in tags)):
            raise AssertionError('external JSC cannot use a portable Linux tag')
        with zipfile.ZipFile(path) as archive:
            names = archive.namelist()
            required = ['sugarbun/_bin/sugarbun', 'sugarbun/__main__.py',
                        'sugarbun/_distribution/LICENSE', 'sugarbun/_distribution/THIRD-PARTY-NOTICES.txt',
                        'sugarbun/_distribution/sbom.cdx.json', 'sugarbun/_distribution/_docs/README.md']
            for member in required:
                if member not in names:
                    raise AssertionError(member)
            if not (any(n.endswith('.dist-info/entry_points.txt') for n in names)):
                raise AssertionError("Release validation failed: any(n.endswith('.dist-info/entry_points.txt') for n in names)")
            metadata = BytesParser().parsebytes(
                archive.read(next(n for n in names if n.endswith('.dist-info/METADATA')))
            )
            if canonicalize_name(metadata.get('Name', '')) != name:
                raise AssertionError('Wheel name and metadata Name differ')
            if metadata.get('Version') != str(version):
                raise AssertionError('Wheel version and metadata Version differ')
            if not metadata.get('Project-URL') or metadata.get('Description-Content-Type', '').split(';')[0].strip() != 'text/markdown':
                raise AssertionError('Wheel metadata needs a project URL and a Markdown description')
            if not (any('.dist-info/licenses/' in n and n.endswith('LICENSE') for n in names)):
                raise AssertionError("Release validation failed: any('.dist-info/licenses/' in n and n.endswith('LICENSE') for n in names)")
            sbom = json.loads(archive.read('sugarbun/_distribution/sbom.cdx.json'))
            validate_bom(sbom, archive.read('sugarbun/_bin/sugarbun'))
            if not (archive.getinfo('sugarbun/_bin/sugarbun').external_attr >> 16 & 0o111):
                raise AssertionError('CLI must be executable')
    elif path.name.endswith('.tar.gz'):
        with tarfile.open(path) as archive:
            names = archive.getnames()
            roots = {n.split('/')[0] for n in names}
            if not (len(roots) == 1):
                raise AssertionError('Release validation failed: len(roots) == 1')
            root = roots.pop()
            relative = {n[len(root)+1:] for n in names}
            if 'pyproject.toml' in relative:
                _, version = parse_sdist_filename(path.name)
                if not (root == f'sugarbun-{version}'):
                    raise AssertionError("Release validation failed: root == f'sugarbun-{version}'")
                for required in ['LICENSE', 'Cargo.lock', 'rust-toolchain.toml', 'bindings/python/sugarbun_build_backend.py',
                                 'crates/sugarbun-cli/src/main.rs', 'scripts/distribution.py', 'licenses/upstream-index.json', 'docs/architecture.md']:
                    if not (required in relative):
                        raise AssertionError(required)
                if not (not any('/_bin/' in n or '/target/' in n for n in names)):
                    raise AssertionError('source archive must not contain local binaries')
            else:
                for required in ['LICENSE', 'THIRD-PARTY-NOTICES.txt', 'sbom.cdx.json', 'README.md', 'docs/architecture.md']:
                    if not (required in relative):
                        raise AssertionError(required)
                if 'sugarbun' not in relative:
                    raise AssertionError('CLI archive must include a sugarbun executable')
                executable = archive.getmember(root + '/sugarbun')
                if not executable.isfile() or not executable.mode & 0o111:
                    raise AssertionError('Archived sugarbun CLI must be a regular executable file')
                validate_bom(json.load(archive.extractfile(root + '/sbom.cdx.json')), archive.extractfile(executable).read())
    else:
        raise AssertionError('Expected .whl or .tar.gz: ' + str(path))
    print('PASS', path.name)


def validate_bom(bom, executable):
    components = {c['name'] for c in bom['components']}
    if not ({'sugarbun', 'sugarbun-cli', 'web-streams-polyfill', 'JavaScriptCore'} <= components):
        raise AssertionError(components)
    if not (bom['metadata']['component']['hashes'][0]['alg'] == 'SHA-256'):
        raise AssertionError('copied CLI digest missing')
    if bom['metadata']['component']['hashes'][0]['content'] != hashlib.sha256(executable).hexdigest():
        raise AssertionError('copied CLI digest does not match the archived executable')


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('usage: check-distributions.py ARCHIVE...')
    for arg in sys.argv[1:]:
        inspect(Path(arg))
