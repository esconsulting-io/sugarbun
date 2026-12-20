"""Run the bundled native CLI with unchanged exit and signal semantics."""
import os
from pathlib import Path
import sys


def main():
    if os.name != 'posix':
        raise SystemExit('sugarbun CLI supports Linux and macOS only')
    # Do not search PATH here: it contains this console script and would recurse.
    executable = Path(__file__).with_name('_bin') / 'sugarbun'
    if not executable.is_file():
        raise SystemExit('sugarbun: bundled CLI missing; reinstall using the supported build backend')
    try:
        os.execv(str(executable), [str(executable), *sys.argv[1:]])
    except OSError as error:
        raise SystemExit(f'sugarbun: could not start the bundled CLI: {error.strerror or error}') from None


if __name__ == '__main__':
    main()
