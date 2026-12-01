#!/usr/bin/env bash
# Sourced by build-android.sh; stdout of resolve_ndk is only the resolved path.
NDK_VERSION="r27b"
NDK_URL="https://dl.google.com/android/repository/android-ndk-${NDK_VERSION}-linux.zip"
# Google's r27b SHA-1 is 6fc476b2e57d7c01ac0c95817746b927035b9749.
# SHA-256 corroborated by F-Droid's Android SDK transparency log:
# https://github.com/f-droid/android-sdk-transparency-log/blob/master/checksums.json
NDK_SHA256="33e16af1a6bbabe12cad54b2117085c07eab7e4fa67cdd831805f0e94fd826c1"

log() { printf '==> %s\n' "$*" >&2; }

verify_sha256() {
  python3 - "$1" "$2" <<'PY'
import hashlib, sys
with open(sys.argv[1], 'rb') as stream:
    digest = hashlib.sha256()
    for chunk in iter(lambda: stream.read(1024 * 1024), b''):
        digest.update(chunk)
if digest.hexdigest() != sys.argv[2]:
    raise SystemExit('SHA-256 mismatch: ' + sys.argv[1])
PY
}

resolve_ndk() {
  local cache="${SUGARBUN_ANDROID_CACHE:-$HOME/android-ndk}"
  local candidate="${SUGARBUN_ANDROID_NDK:-${ANDROID_NDK_HOME:-$cache/android-ndk-${NDK_VERSION}}}"
  if [[ ! -x "$candidate/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ]]; then
    if [[ -n "${SUGARBUN_ANDROID_NDK:-}${ANDROID_NDK_HOME:-}" ]]; then
      echo "build-android: NDK clang not found under $candidate" >&2
      return 1
    fi
    log "downloading Android NDK $NDK_VERSION"
    mkdir -p "$cache"
    local zip="$cache/android-ndk-${NDK_VERSION}-linux.zip"
    curl -fL --retry 3 -o "$zip" "$NDK_URL"
    verify_sha256 "$zip" "$NDK_SHA256" || return 1
    unzip -q -o "$zip" -d "$cache"
    rm -f "$zip"
  fi
  if [[ ! -x "$candidate/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ]]; then
    echo "build-android: NDK unpack did not produce $candidate" >&2
    return 1
  fi
  python3 - "$candidate/source.properties" <<'PYTHON'
from pathlib import Path
import sys
properties = Path(sys.argv[1])
if not properties.is_file():
    raise SystemExit('build-android: NDK source.properties is missing')
revision = next((line.split('=', 1)[1].strip() for line in properties.read_text().splitlines()
                 if line.split('=', 1)[0].strip() == 'Pkg.Revision'), None)
if revision != '27.1.12297006':
    raise SystemExit('build-android: expected NDK 27.1.12297006 (r27b), got ' + str(revision))
PYTHON
  printf '%s\n' "$candidate"
}
