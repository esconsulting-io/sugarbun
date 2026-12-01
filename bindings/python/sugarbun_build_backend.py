"""PEP 517 backend: every wheel includes the real CLI, including sdist builds."""
from email.message import EmailMessage
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile

import maturin
from packaging.version import Version

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]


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
    subprocess.run(['cargo', 'build', '--locked', '--release', '-p', 'sugarbun-cli'], cwd=ROOT, env=env, check=True)
    cargo_target = Path(env.get('CARGO_TARGET_DIR', ROOT / 'target'))
    if not cargo_target.is_absolute():
        cargo_target = ROOT / cargo_target
    binary = cargo_target / (target if env.get('CARGO_BUILD_TARGET') else '') / 'release/sugarbun'
    package = HERE / 'python/sugarbun'
    (package / '_bin').mkdir(exist_ok=True)
    shutil.copy2(binary, package / '_bin/sugarbun')
    spec = importlib.util.spec_from_file_location('distribution', ROOT / 'scripts/distribution.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    module.stage(package / '_distribution', target, ['sugarbun-cli', 'sugarbun-python'], binary)


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    settings = dict(config_settings or {})
    if settings or os.environ.get('MATURIN_PEP517_ARGS'):
        raise RuntimeError('Custom maturin arguments are unsupported: CLI and extension must share the native build contract')
    _prepare()
    # Linux has an external JSC dependency; never make a manylinux claim.
    linux = os.uname().sysname == 'Linux'
    if linux:
        os.environ['MATURIN_PEP517_ARGS'] = '--compatibility linux'
    try:
        return maturin.build_wheel(wheel_directory, settings, metadata_directory)
    finally:
        if linux:
            os.environ.pop('MATURIN_PEP517_ARGS', None)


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
        config = (HERE / 'pyproject.toml').read_text().replace('backend-path = ["."]', 'backend-path = ["bindings/python"]')
        config = config.replace('readme = "README.md"', 'readme = "bindings/python/README.md"')
        config = config.replace('python-source = "python"', 'python-source = "bindings/python/python"')
        config = config.replace('manifest-path = "Cargo.toml"', 'manifest-path = "bindings/python/Cargo.toml"')
        config = config.replace('path = "python/', 'path = "bindings/python/python/')
        (stage / 'pyproject.toml').write_text(config)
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
