#!/usr/bin/env bash
# Cross-compile libsugarbun.so for Android against the jsc-android prebuild.
#
#   scripts/build-android.sh [rust-target ...]
#
# Default targets: aarch64-linux-android x86_64-linux-android
# Also accepted: armv7-linux-androideabi i686-linux-android
#
# Downloads (unless already present):
#   * Android NDK r27b, the NDK that built this libjsc (API 24)
#   * io.github.react-native-community:jsc-android:2026004.0.1 from Maven
#     Central. That AAR is the prebuilt of jectivex/jsc-android (WebKitGTK
#     2.26.4). WebKit is not built from source.
#
# Environment:
#   SUGARBUN_ANDROID_NDK   NDK root. Else ANDROID_NDK_HOME, else
#                          $HOME/android-ndk/android-ndk-r27b (downloaded).
#   SUGARBUN_ANDROID_API   Platform API. Default 24, libjsc's minimum.
#   SUGARBUN_ANDROID_OUT   Directory for tarballs. Default: <repo>/dist
#
# Each tarball is sugarbun-<version>-<target>.tar.gz plus a .sha256 file.
# It contains libsugarbun.so, libjsc.so, libc++_shared.so, the C header,
# a small harness, and the license notices. See docs/android.md.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
API="${SUGARBUN_ANDROID_API:-24}"
JSC_VERSION="2026004.0.1"
JSC_AAR_SHA256="349eea406904de65f68b03c3141592171415c9d11eb78ec6a9d8fd04e81daf82"
JSC_AAR_URL="https://repo1.maven.org/maven2/io/github/react-native-community/jsc-android/${JSC_VERSION}/jsc-android-${JSC_VERSION}.aar"
NDK_VERSION="r27b"
NDK_URL="https://dl.google.com/android/repository/android-ndk-${NDK_VERSION}-linux.zip"
OUT="${SUGARBUN_ANDROID_OUT:-$ROOT/dist}"

if [[ $# -eq 0 ]]; then
  TARGETS=(aarch64-linux-android x86_64-linux-android)
else
  TARGETS=("$@")
fi

log() { printf '==> %s\n' "$*"; }

need() {
  command -v "$1" >/dev/null || { echo "build-android: need $1 on PATH" >&2; exit 1; }
}
need curl
need unzip
need python3
need rustup
need cargo

resolve_ndk() {
  local candidate=""
  if [[ -n "${SUGARBUN_ANDROID_NDK:-}" ]]; then
    candidate="$SUGARBUN_ANDROID_NDK"
  elif [[ -n "${ANDROID_NDK_HOME:-}" ]]; then
    candidate="$ANDROID_NDK_HOME"
  else
    candidate="$HOME/android-ndk/android-ndk-${NDK_VERSION}"
  fi
  if [[ ! -x "$candidate/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ]]; then
    if [[ -n "${SUGARBUN_ANDROID_NDK:-}${ANDROID_NDK_HOME:-}" ]]; then
      echo "build-android: NDK clang not found under $candidate" >&2
      exit 1
    fi
    log "downloading Android NDK $NDK_VERSION"
    mkdir -p "$HOME/android-ndk"
    local zip="$HOME/android-ndk/android-ndk-${NDK_VERSION}-linux.zip"
    curl -fL --retry 3 -o "$zip" "$NDK_URL"
    unzip -q -o "$zip" -d "$HOME/android-ndk"
    rm -f "$zip"
  fi
  if [[ ! -x "$candidate/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ]]; then
    echo "build-android: NDK unpack did not produce $candidate" >&2
    exit 1
  fi
  printf '%s\n' "$candidate"
}

# rust triple -> "jsc abi dir|clang prefix|libc++ dir|cargo env key"
map_target() {
  case "$1" in
    aarch64-linux-android)
      echo "arm64-v8a|aarch64-linux-android|aarch64-linux-android|AARCH64_LINUX_ANDROID"
      ;;
    x86_64-linux-android)
      echo "x86_64|x86_64-linux-android|x86_64-linux-android|X86_64_LINUX_ANDROID"
      ;;
    armv7-linux-androideabi)
      echo "armeabi-v7a|armv7a-linux-androideabi|arm-linux-androideabi|ARMV7_LINUX_ANDROIDEABI"
      ;;
    i686-linux-android)
      echo "x86|i686-linux-android|i686-linux-android|I686_LINUX_ANDROID"
      ;;
    *)
      echo "build-android: unsupported target $1" >&2
      exit 1
      ;;
  esac
}

NDK="$(resolve_ndk)"
PRE="$NDK/toolchains/llvm/prebuilt/linux-x86_64"
LLVM_NM="$PRE/bin/llvm-nm"
LLVM_READELF="$PRE/bin/llvm-readelf"
export PATH="$PRE/bin:$PATH"

JSC_DIR="$ROOT/target/jsc-android"
AAR="$JSC_DIR/jsc-android-${JSC_VERSION}.aar"
if [[ ! -f "$AAR" ]]; then
  log "downloading jsc-android $JSC_VERSION"
  mkdir -p "$JSC_DIR"
  curl -fL --retry 3 -o "$AAR" "$JSC_AAR_URL"
fi
echo "$JSC_AAR_SHA256  $AAR" | sha256sum -c -
if [[ ! -f "$JSC_DIR/jni/arm64-v8a/libjsc.so" ]]; then
  unzip -q -o "$AAR" -d "$JSC_DIR"
fi

VERSION="$(python3 -c 'import tomllib; print(tomllib.load(open("'"$ROOT"'/Cargo.toml", "rb"))["workspace"]["package"]["version"])')"
mkdir -p "$OUT"

# 16 KiB pages, matching this libjsc and Android 15. armv7 stays on the
# NDK default (the 32-bit prebuild is not a 16 KiB target).
page_flag() {
  case "$1" in
    aarch64-linux-android|x86_64-linux-android)
      printf '%s' "-C link-arg=-Wl,-z,max-page-size=16384"
      ;;
    *) printf '' ;;
  esac
}

for target in "${TARGETS[@]}"; do
  IFS='|' read -r abi clang_prefix cxx_dir cargo_key <<<"$(map_target "$target")"
  jsc_lib="$JSC_DIR/jni/$abi"
  if [[ ! -f "$jsc_lib/libjsc.so" ]]; then
    echo "build-android: no libjsc.so for $abi in $jsc_lib" >&2
    exit 1
  fi
  clang="$PRE/bin/${clang_prefix}${API}-clang"
  cxx="$PRE/bin/${clang_prefix}${API}-clang++"
  if [[ ! -x "$clang" ]]; then
    echo "build-android: missing $clang" >&2
    exit 1
  fi
  cxx_shared="$PRE/sysroot/usr/lib/$cxx_dir/libc++_shared.so"
  if [[ ! -f "$cxx_shared" ]]; then
    echo "build-android: missing $cxx_shared" >&2
    exit 1
  fi

  log "cargo build -p sugarbun-ffi --release --target $target"
  rustup target add "$target" >/dev/null
  env_linker="CARGO_TARGET_${cargo_key}_LINKER"
  env_flags="CARGO_TARGET_${cargo_key}_RUSTFLAGS"
  cc_var="CC_${target//-/_}"
  cxx_var="CXX_${target//-/_}"
  ar_var="AR_${target//-/_}"
  flags="-C link-arg=-Wl,-soname,libsugarbun.so"
  extra="$(page_flag "$target")"
  if [[ -n "$extra" ]]; then flags="$flags $extra"; fi

  (
    cd "$ROOT"
    export SUGARBUN_JSC_LIB_DIR="$jsc_lib"
    export "$env_linker=$clang"
    export "$env_flags=$flags"
    export "$cc_var=$clang"
    export "$cxx_var=$cxx"
    export "$ar_var=$PRE/bin/llvm-ar"
    cargo build --locked --release -p sugarbun-ffi --target "$target"
  )

  built="$ROOT/target/$target/release/libsugarbun_ffi.so"
  stage="$ROOT/target/android/$target"
  rm -rf "$stage"
  mkdir -p "$stage/include"
  cp "$built" "$stage/libsugarbun.so"
  cp "$jsc_lib/libjsc.so" "$stage/libjsc.so"
  cp "$cxx_shared" "$stage/libc++_shared.so"
  cp "$ROOT/crates/sugarbun-ffi/include/sugarbun.h" "$stage/include/sugarbun.h"
  cp "$ROOT/LICENSE" "$ROOT/README.md" "$stage/"
  cp "$ROOT/scripts/android-NOTICE" "$stage/NOTICE"

  log "link the harness ($target)"
  "$clang" -O2 -fPIE -pie \
    -I "$stage/include" \
    "$ROOT/tests/android/harness.c" \
    -L "$stage" -lsugarbun -ljsc \
    -Wl,-rpath-link,"$stage" \
    -o "$stage/sugarbun-android-harness"

  {
    echo "sugarbun $VERSION"
    echo "target $target"
    echo "jsc-android $JSC_VERSION ($JSC_AAR_URL)"
    echo "ndk $NDK_VERSION api $API"
    echo
    echo "libsugarbun.so"
    "$LLVM_READELF" -d "$stage/libsugarbun.so" | grep -E 'SONAME|NEEDED' || true
    echo
    echo "libjsc.so dynamic symbols this build cares about"
  } >"$stage/SYMBOLS.txt"
  # Dump nm once. `grep -q` on a pipe trips `pipefail` when nm dies on
  # SIGPIPE, which would mark a present symbol absent.
  "$LLVM_NM" -D "$stage/libjsc.so" >"$stage/libjsc.dynsym"
  {
    for sym in \
      JSGlobalContextCreate \
      JSEvaluateScript \
      JSContextGetGroup \
      JSContextGroupSetExecutionTimeLimit \
      _ZN3JSC7Options13gcMaxHeapSizeE \
      _ZN3JSC7Options13gcMaxHeapSizeEv \
      _ZN3JSC7Options12forceRAMSizeE \
      _ZN3JSC7Options12forceRAMSizeEv \
      _ZN3JSC7Options11maxHeapSizeE \
      _ZN3JSC7Options11maxHeapSizeEv \
      _ZN3JSC7Options28maxHeapSizeAsRAMSizeMultipleE \
      _ZN3JSC7Options28maxHeapSizeAsRAMSizeMultipleEv
    do
      if grep -q " ${sym}\$" "$stage/libjsc.dynsym"; then
        echo "present $sym"
      else
        echo "absent  $sym"
      fi
    done
  } >>"$stage/SYMBOLS.txt"
  rm -f "$stage/libjsc.dynsym"

  for sym in JSGlobalContextCreate JSEvaluateScript JSContextGetGroup JSContextGroupSetExecutionTimeLimit; do
    if ! grep -q "^present $sym\$" "$stage/SYMBOLS.txt"; then
      echo "build-android: libjsc.so is missing $sym, which libsugarbun.so calls" >&2
      cat "$stage/SYMBOLS.txt" >&2
      exit 1
    fi
  done
  if ! grep -q 'SONAME.*libsugarbun.so' "$stage/SYMBOLS.txt"; then
    echo "build-android: libsugarbun.so soname is not libsugarbun.so" >&2
    cat "$stage/SYMBOLS.txt" >&2
    exit 1
  fi
  if ! grep -q 'NEEDED.*libjsc.so' "$stage/SYMBOLS.txt"; then
    echo "build-android: libsugarbun.so does not need libjsc.so" >&2
    cat "$stage/SYMBOLS.txt" >&2
    exit 1
  fi

  log "package $target"
  "$ROOT/scripts/package-android.sh" "$stage" "$VERSION" "$target" "$OUT"
done

log "android artifacts in $OUT"
ls -l "$OUT"/sugarbun-*-linux-android*.tar.gz "$OUT"/sugarbun-*-linux-androideabi*.tar.gz 2>/dev/null || true
