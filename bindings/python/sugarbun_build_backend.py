"""PEP 517 backend: every wheel includes the real CLI, including sdist builds."""
from email.message import EmailMessage
import importlib.util
import json
import struct
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

import maturin
import tomli_w
from packaging.version import Version

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


def _check_native_cli(binary, host):
    with binary.open('rb') as stream:
        header = stream.read(64)
    if 'linux' in host and header.startswith(b'\x7fELF') and len(header) >= 20:
        machine = struct.unpack('<H' if header[5] == 1 else '>H', header[18:20])[0]
        expected = 183 if host.startswith('aarch64-') else 62 if host.startswith('x86_64-') else None
    elif 'apple-darwin' in host and header[:4] == b'\xcf\xfa\xed\xfe' and len(header) >= 8:
        machine = struct.unpack('<I', header[4:8])[0]
        expected = 0x100000c if host.startswith('aarch64-') else 0x1000007 if host.startswith('x86_64-') else None
    else:
        raise RuntimeError(f'Unsupported CLI executable format for the native {host} wheel')
    if expected is None or machine != expected:
        raise RuntimeError('Cargo built a non-native CLI; remove the cross target from Cargo config')


def _prepare():
    target = os.environ.get('CARGO_BUILD_TARGET')
    host = subprocess.check_output(['rustc', '-vV'], text=True).split('host: ')[1].splitlines()[0]
    target = target or host
    if target != host:
        raise RuntimeError('Python wheels must be built natively on their target OS/architecture')
    if os.uname().sysname == 'Darwin':
        # Use one deployment target for the copied CLI and Python extension.
        os.environ.setdefault('MACOSX_DEPLOYMENT_TARGET', '15.0')
        if Version(os.environ['MACOSX_DEPLOYMENT_TARGET']) < Version('15.0'):
            raise RuntimeError('Published macOS wheels require deployment target 15.0 or newer')
    env = os.environ.copy()
    env.setdefault('CARGO_BUILD_JOBS', '2')
    package = HERE / 'python/sugarbun'
    bin_dir = package / '_bin'
    shutil.rmtree(bin_dir, ignore_errors=True)
    build = subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'sugarbun-cli',
                            '--message-format=json-render-diagnostics'],
                           cwd=ROOT, env=env, check=True, stdout=subprocess.PIPE, text=True)
    artifacts = [json.loads(line) for line in build.stdout.splitlines() if line.startswith('{')]
    executables = [Path(item['executable']) for item in artifacts
                   if item.get('reason') == 'compiler-artifact' and item.get('executable')
                   and item['target']['name'] == 'sugarbun' and 'bin' in item['target']['kind']]
    if len(executables) != 1 or not executables[0].is_file():
        raise RuntimeError('Cargo did not report exactly one built sugarbun executable')
    binary = executables[0]
    # Cargo config can select a target without CARGO_BUILD_TARGET.
    _check_native_cli(binary, host)
    bin_dir.mkdir(parents=True)
    shutil.copy2(binary, bin_dir / 'sugarbun')
    spec = importlib.util.spec_from_file_location('distribution', ROOT / 'scripts/distribution.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.stage(package / '_distribution', target, ['sugarbun-cli', 'sugarbun-python'], bin_dir / 'sugarbun')


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    settings = dict(config_settings or {})
    if settings or os.environ.get('MATURIN_PEP517_ARGS'):
        raise RuntimeError('Custom maturin arguments are unsupported: CLI and extension must share the native build contract')
    _prepare()
    # Linux has an external JSC dependency; never make a manylinux claim.
    if os.uname().sysname == 'Linux':
        settings['maturin.build-args'] = ['--compatibility', 'linux']
    return maturin.build_wheel(wheel_directory, settings, metadata_directory)


def build_sdist(sdist_directory, config_settings=None):
    try:
        import tomllib
    except ImportError:
        import tomli as tomllib
    project = tomllib.loads((HERE / 'pyproject.toml').read_text())['project']
    version = str(Version(project['version']))
    name = 'sugarbun-' + version
    dest = Path(sdist_directory).resolve()
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        stage = Path(temp) / name
        stage.mkdir()
        # The same tracked-file manifest powers both docs and source archives.
        spec = importlib.util.spec_from_file_location('distribution', ROOT / 'scripts/distribution.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        module.copy_sources(stage)
        config = tomllib.loads((HERE / 'pyproject.toml').read_text())
        config['build-system']['backend-path'] = ['bindings/python']
        config['project']['readme'] = 'bindings/python/README.md'
        native = config['tool']['maturin']
        for key in ('python-source', 'manifest-path'):
            native[key] = 'bindings/python/' + native[key]
        for entry in native.get('include', []):
            entry['path'] = 'bindings/python/' + entry['path']
        native['exclude'] = ['bindings/python/' + path for path in native.get('exclude', [])]
        (stage / 'pyproject.toml').write_text(tomli_w.dumps(config))
        metadata = EmailMessage()
        for key, value in [('Metadata-Version', '2.4'), ('Name', project['name']),
                           ('Version', version), ('Summary', project['description']),
                           ('License-Expression', project['license']), ('License-File', 'LICENSE'),
                           ('Requires-Python', project['requires-python']),
                           ('Description-Content-Type', 'text/markdown')]:
            metadata[key] = value
        for label, url in project['urls'].items():
            metadata['Project-URL'] = label + ', ' + url
        metadata.set_payload((HERE / 'README.md').read_text())
        (stage / 'PKG-INFO').write_text(metadata.as_string())
        with tarfile.open(dest / (name + '.tar.gz'), 'w:gz') as archive:
            archive.add(stage, arcname=name)
    return name + '.tar.gz'


def get_requires_for_build_wheel(config_settings=None):
    return maturin.get_requires_for_build_wheel(config_settings)


def get_requires_for_build_sdist(config_settings=None):
    return []
