#!/usr/bin/env bash
# Package a built sugarbun CLI as a release tarball plus its SHA-256 file.
#
#   scripts/package-cli.sh <binary> <version> <target-triple> <out-dir>
#
# Writes <out-dir>/sugarbun-<version>-<target>.tar.gz, which unpacks to
# sugarbun-<version>-<target>/{sugarbun,LICENSE,README.md}, and
# <out-dir>/sugarbun-<version>-<target>.tar.gz.sha256 in `sha256sum` format.
set -euo pipefail

if [[ $# -ne 4 ]]; then
  echo "usage: $0 <binary> <version> <target-triple> <out-dir>" >&2
  exit 2
fi
BIN="$1" VERSION="$2" TARGET="$3" OUT="$4"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
NAME="sugarbun-$VERSION-$TARGET"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/$NAME" "$OUT"
cp "$BIN" "$STAGE/$NAME/sugarbun"
chmod 755 "$STAGE/$NAME/sugarbun"
python3 "$ROOT/scripts/distribution.py" "$STAGE/$NAME" --target "$TARGET" --package sugarbun-cli --binary "$STAGE/$NAME/sugarbun"
cp -R "$STAGE/$NAME/_docs/." "$STAGE/$NAME/"
rm -rf "$STAGE/$NAME/_docs"

OUT="$(cd "$OUT" && pwd)"
COPYFILE_DISABLE=1 tar -C "$STAGE" -czf "$OUT/$NAME.tar.gz" "$NAME"
if command -v sha256sum >/dev/null; then
  (cd "$OUT" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
else
  (cd "$OUT" && shasum -a 256 "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
fi
cat "$OUT/$NAME.tar.gz.sha256"
