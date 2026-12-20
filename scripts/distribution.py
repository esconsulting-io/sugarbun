"""Build-target provenance, complete license texts, and offline documentation.

The dependency inventory is a conservative normal+build closure from Cargo's
resolved target graph (not a claim that every crate survives the linker).
"""
import argparse
import hashlib
import json
import plistlib
import re
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def output(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def sha256_path(path):
    digest = hashlib.sha256()
    with path.open('rb') as binary:
        for chunk in iter(lambda: binary.read(1024 * 1024), b''):
            digest.update(chunk)
    return digest.hexdigest()


def source_files():
    """Only tracked sources, or the same manifest carried inside an sdist."""
    if (ROOT / '.git').exists():
        names = subprocess.check_output(
            ['git', 'ls-files', '-z'], cwd=ROOT, text=True
        ).split('\0')
    else:
        names = json.loads((ROOT / 'SOURCE-FILES.json').read_text())
    files = []
    for name in names:
        if not name:
            continue
        path = Path(name)
        if path.is_absolute() or '..' in path.parts:
            raise RuntimeError('Unsafe source manifest path: ' + name)
        source = ROOT / path
        if not source.is_file():
            raise RuntimeError('Tracked source is missing: ' + name)
        if source.is_symlink() and not source.resolve().is_relative_to(ROOT.resolve()):
            raise RuntimeError('Source symlink escapes the repository: ' + name)
        files.append(name)
    return sorted(files)


def copy_sources(destination):
    files = source_files()
    for name in files:
        dest = Path(destination) / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / name, dest, follow_symlinks=False)
    (Path(destination) / 'SOURCE-FILES.json').write_text(json.dumps(files, indent=2) + '\n')


def stage(destination, target, packages, binary=None):
    destination = Path(destination)
    for generated in ('licenses', '_docs'):
        shutil.rmtree(destination / generated, ignore_errors=True)
    destination.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / 'LICENSE', destination / 'LICENSE')
    docs = destination / '_docs'
    docs.mkdir(exist_ok=True)
    # A repository-shaped offline manual, including referenced source/examples.
    # Never copy arbitrary local files from a developer's checkout.
    copy_sources(docs)
    metadata = json.loads(output('cargo', 'metadata', '--locked', '--format-version', '1', '--filter-platform', target))
    selected = set()
    for package in packages:
        tree = output('cargo', 'tree', '--locked', '--target', target, '-p', package,
                      '--edges', 'normal,build', '--prefix', 'none', '--format', '{p}')
        for line in tree.splitlines():
            match = re.match(r'(\S+) v(\S+)', line)
            if match:
                selected.add(match.groups())
    components = []
    notices = ['SugarBun distribution notices', '',
               'Root project: MIT (LICENSE). Third-party terms are preserved below.',
               'Cargo inventory: resolved normal and build dependencies for ' + target + '.',
               'Build dependencies may not be linked into the shipped binary.',
               'System JavaScriptCore is external and updated by the OS distributor.', '']
    licenses = destination / 'licenses'
    licenses.mkdir(exist_ok=True)
    missing = []
    supplements = json.loads((ROOT / 'licenses/upstream-index.json').read_text())
    for package in sorted(metadata['packages'], key=lambda p: (p['name'], p['version'])):
        if (package['name'], package['version']) not in selected:
            continue
        source = Path(package['manifest_path']).parent
        ident = package['name'] + '-' + package['version']
        files = []
        # Some crates keep notices in license/ or bundled native sources. Include
        # all license/notice/copyright files from the exact downloaded crate.
        for path in source.rglob('*') if package['source'] else source.glob('*'):
            if path.is_file() and re.match(r'^(licen[sc]e|copying|copyright|notice)([.\-_]|$)', path.name, re.I):
                files.append(path)
        if package.get('license_file'):
            files.append(source / package['license_file'])
        if not package['source']:
            files.append(ROOT / 'LICENSE')
        files = sorted(set(files))
        supplement = supplements.get(ident)
        if not files and supplement:
            for item in supplement['files']:
                extra = ROOT / item['path']
                if hashlib.sha256(extra.read_bytes()).hexdigest() != item['sha256']:
                    raise RuntimeError('License supplement digest mismatch: ' + str(extra))
                files.append(extra)
        if not files:
            missing.append(ident)
        copied = []
        for path in files:
            relative = path.relative_to(source) if path.is_relative_to(source) else (Path('supplements') / path.relative_to(ROOT / 'licenses') if package['source'] else Path('LICENSE'))
            dest = licenses / ident / relative
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(path, dest)
            copied.append(str(dest.relative_to(destination)))
        notices.extend([ident + ': ' + (package['license'] or 'see license file'),
                        'Source: ' + (package.get('repository') or package.get('source') or 'this repository'),
                        'Texts: ' + ', '.join(copied), ''])
        comp = {'type': 'library', 'bom-ref': 'pkg:cargo/' + package['name'] + '@' + package['version'],
                'name': package['name'], 'version': package['version'],
                'purl': 'pkg:cargo/' + package['name'] + '@' + package['version'],
                'properties': [{'name': 'sugarbun:source', 'value': package.get('source') or 'workspace'},
                               {'name': 'sugarbun:inventory', 'value': 'normal-and-build-closure'}]}
        if package['license']:
            comp['licenses'] = [{'expression': package['license'].replace('/', ' OR ')}]
        if package.get('repository'):
            comp['externalReferences'] = [{'type': 'vcs', 'url': package['repository']}]
        if supplement:
            comp['properties'].append({'name': 'sugarbun:license-provenance', 'value': json.dumps(supplement, sort_keys=True)})
        components.append(comp)
    if missing:
        raise RuntimeError('Missing upstream license texts; supply reviewed exact-source supplements: ' + ', '.join(missing))
    stream_license = ROOT / 'crates/sugarbun/src/worker/web-streams-polyfill.LICENSE'
    shutil.copy2(stream_license, licenses / 'web-streams-polyfill-LICENSE')
    components.append({'type': 'library', 'bom-ref': 'pkg:npm/web-streams-polyfill@4.3.0',
                       'name': 'web-streams-polyfill', 'version': '4.3.0',
                       'purl': 'pkg:npm/web-streams-polyfill@4.3.0', 'licenses': [{'expression': 'MIT'}],
                       'hashes': [{'alg': 'SHA-256', 'content': hashlib.sha256((ROOT / 'crates/sugarbun/src/worker/web-streams-polyfill.js').read_bytes()).hexdigest()}]})
    notices += ['web-streams-polyfill 4.3.0: MIT', 'Text: licenses/web-streams-polyfill-LICENSE', '']
    engine = {'type': 'library', 'bom-ref': 'external:javascriptcore', 'name': 'JavaScriptCore',
              'scope': 'required', 'properties': [{'name': 'sugarbun:provision', 'value': 'OS-managed external runtime; not bundled'}]}
    if 'linux' in target and 'android' not in target:
        engine['version'] = output('pkg-config', '--modversion', 'javascriptcoregtk-6.0')
        engine['properties'].append({'name': 'sugarbun:soname', 'value': 'libjavascriptcoregtk-6.0.so.1'})
    elif 'apple' in target:
        os_version = output('sw_vers', '-productVersion')
        info = Path('/System/Library/Frameworks/JavaScriptCore.framework/Resources/Info.plist')
        if info.is_file():
            engine['version'] = str(plistlib.loads(info.read_bytes())['CFBundleVersion'])
            engine['properties'].append({'name': 'sugarbun:version-kind', 'value': 'Apple JavaScriptCore framework CFBundleVersion'})
        else:
            engine['version'] = os_version
            engine['properties'].append({'name': 'sugarbun:version-kind', 'value': 'macOS version fallback; framework plist unavailable'})
        engine['properties'].append({'name': 'sugarbun:build-host-macos', 'value': os_version})
    components.append(engine)
    version = next(p['version'] for p in metadata['packages'] if p['name'] == 'sugarbun')
    root = {'type': 'application', 'bom-ref': 'sugarbun-distribution', 'name': 'sugarbun', 'version': version,
            'properties': [{'name': 'sugarbun:target', 'value': target}],
            'licenses': [{'expression': 'MIT'}]}
    if binary:
        root['hashes'] = [{'alg': 'SHA-256', 'content': sha256_path(Path(binary))}]
    (destination / 'THIRD-PARTY-NOTICES.txt').write_text('\n'.join(notices))
    (destination / 'sbom.cdx.json').write_text(json.dumps({'bomFormat': 'CycloneDX', 'specVersion': '1.5', 'version': 1,
        'metadata': {'component': root}, 'components': components,
        'dependencies': [{'ref': 'sugarbun-distribution', 'dependsOn': [c['bom-ref'] for c in components]}]}, indent=2) + '\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('destination')
    parser.add_argument('--target', required=True)
    parser.add_argument('--package', action='append', required=True)
    parser.add_argument('--binary')
    args = parser.parse_args()
    stage(args.destination, args.target, args.package, args.binary)
