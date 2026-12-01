#!/usr/bin/env python3
"""Print the PEP 440 spelling used by Python distribution filenames."""
import sys
from packaging.version import Version

if len(sys.argv) != 2:
    raise SystemExit('usage: distribution-version.py CARGO_VERSION')
print(Version(sys.argv[1]))
