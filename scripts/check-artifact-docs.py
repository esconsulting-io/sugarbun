#!/usr/bin/env python3
"""Check links in the documentation users actually receive (Python >=3.12)."""
from pathlib import Path, PurePosixPath
import subprocess
import sys
import tarfile
import tempfile
import zipfile

CHECKER = Path(__file__).resolve().with_name('check-docs.py')


def check(artifact):
    with tempfile.TemporaryDirectory() as directory:
        destination = Path(directory)
        if artifact.suffix == '.whl':
            prefix = 'sugarbun/_distribution/_docs/'
            with zipfile.ZipFile(artifact) as archive:
                docs = [info for info in archive.infolist() if info.filename.startswith(prefix)]
                if not docs:
                    raise ValueError(f'No packaged documentation in {artifact}')
                for info in docs:
                    path = PurePosixPath(info.filename)
                    if path.is_absolute() or '..' in path.parts:
                        raise ValueError(f'Unsafe documentation path: {path}')
                    archive.extract(info, destination)
            root = destination / prefix
        else:
            with tarfile.open(artifact) as archive:
                archive.extractall(destination, filter='data')
            roots = list(destination.iterdir())
            if len(roots) != 1 or not roots[0].is_dir():
                raise ValueError(f'Expected one archive root: {artifact}')
            root = roots[0]
        subprocess.run([sys.executable, str(CHECKER), '--docs-root', str(root), '--links-only'], check=True)
        print(f'Packaged documentation passed: {artifact.name}')


if __name__ == '__main__':
    if len(sys.argv) < 2:
        raise SystemExit('usage: check-artifact-docs.py ARCHIVE...')
    for argument in sys.argv[1:]:
        check(Path(argument))
