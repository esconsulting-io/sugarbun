#!/usr/bin/env bash
# Package one Android libsugarbun staging directory.
#
#   scripts/package-android.sh <stage-dir> <version> <target-triple> <out-dir>
#
# <stage-dir> already holds libsugarbun.so, libjsc.so, libc++_shared.so,
# include/sugarbun.h, the harness, LICENSE, README.md, NOTICE, SYMBOLS.txt.
# Writes <out-dir>/sugarbun-<version>-<target>.tar.gz and a .sha256 file.
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: $0 <stage-dir> <version> <target-triple> <out-dir>" >&2
  exit 2
fi
STAGE_IN="$1" VERSION="$2" TARGET="$3" OUT="$4"
if [[ "${SUGARBUN_ANDROID_INTERNAL:-}" != 1 || ! -f "$STAGE_IN/INTERNAL-ONLY" ]]; then
  echo 'Android public redistribution is blocked: exact source/license and security maintenance review required (scripts/android-engine.json)' >&2
  exit 2
fi
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
python3 - "$STAGE_IN/engine-provenance.json" "$ROOT/scripts/android-engine.json" <<'PYTHON'
import json, sys
with open(sys.argv[1]) as staged, open(sys.argv[2]) as pinned:
    evidence, expected = json.load(staged), json.load(pinned)
if evidence != expected or evidence.get('public_redistribution') is not False:
    raise SystemExit('Android stage does not match the pinned internal-only provenance')
PYTHON
NAME="sugarbun-internal-$VERSION-$TARGET"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME" "$OUT"
cp -a "$STAGE_IN"/. "$STAGE/$NAME/"
# The copy is the tarball root; drop anything the build left that is not a file we ship.
find "$STAGE/$NAME" -type d -empty -delete || true

OUT="$(cd "$OUT" && pwd)"
COPYFILE_DISABLE=1 tar -C "$STAGE" -czf "$OUT/$NAME.tar.gz" "$NAME"
if command -v sha256sum >/dev/null; then
  (cd "$OUT" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
else
  (cd "$OUT" && shasum -a 256 "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
fi
cat "$OUT/$NAME.tar.gz.sha256"
