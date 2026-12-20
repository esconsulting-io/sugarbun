#!/usr/bin/env python3
"""Select version-matched PyPI distributions; external-JSC Linux wheels stay on GitHub."""
import argparse
from pathlib import Path
import shutil

from packaging.utils import parse_sdist_filename, parse_wheel_filename
from packaging.version import Version


def select(assets, version, include_sdist):
    expected = Version(version)
    wheels = []
    for path in sorted(assets.glob('*.whl')):
        name, actual, _, tags = parse_wheel_filename(path.name)
        if name != 'sugarbun' or actual != expected:
            raise ValueError(f'Unexpected distribution: {path.name}')
        if all(t.platform.startswith('linux_') for t in tags):
            continue
        if not all(t.platform.startswith('macosx_') and t.platform.endswith('_arm64') for t in tags):
            raise ValueError(f'Unvalidated wheel platform: {path.name}')
        wheels.append(path)
    if not wheels:
        raise ValueError('No validated macOS wheels for PyPI')
    if include_sdist:
        source = assets / f'sugarbun-{expected}.tar.gz'
        name, actual = parse_sdist_filename(source.name)
        if name != 'sugarbun' or actual != expected or not source.is_file():
            raise ValueError(f'Missing normalized sdist: {source.name}')
        wheels.append(source)
    return wheels


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('assets', type=Path)
    parser.add_argument('destination', type=Path)
    parser.add_argument('--version', required=True)
    parser.add_argument('--include-sdist', action='store_true')
    args = parser.parse_args()
    paths = select(args.assets, args.version, args.include_sdist)
    args.destination.mkdir()  # Fail if stale files from another version exist.
    for path in paths:
        shutil.copy2(path, args.destination / path.name)
        print(path.name)


if __name__ == '__main__':
    main()
