#!/usr/bin/env bash
# Type-check the whole workspace for aarch64-apple-darwin from Linux.
#
# This compiles the macOS backend (JavaScriptCore C API), the setrlimit
# supervisor path, and everything else, but does not link: there is no
# macOS SDK here. Zig supplies macOS libc headers for the C build scripts
# (ring, blake3). It proves the macOS code compiles, not that it works.
#
#   pip install ziglang && scripts/check-macos.sh
set -euo pipefail
cd "$(dirname "$0")/.."

PY="${PYTHON:-python3}"
"$PY" -m ziglang version >/dev/null 2>&1 || { echo "install zig first: pip install ziglang" >&2; exit 1; }
rustup target add aarch64-apple-darwin >/dev/null

WRAP="$(mktemp -d)"
trap 'rm -rf "$WRAP"' EXIT
cat > "$WRAP/cc" <<EOF
#!/usr/bin/env bash
args=()
skip=0
for a in "\$@"; do
  if [[ \$skip == 1 ]]; then skip=0; continue; fi
  case "\$a" in
    --target=*|-mmacosx-version-min=*|-mmacos-version-min=*) ;;
    -arch|-target) skip=1 ;;
    *) args+=("\$a") ;;
  esac
done
exec "$PY" -m ziglang cc -target aarch64-macos "\${args[@]}"
EOF
printf '#!/usr/bin/env bash\nexec "%s" -m ziglang ar "$@"\n' "$PY" > "$WRAP/ar"
chmod +x "$WRAP/cc" "$WRAP/ar"

CC_aarch64_apple_darwin="$WRAP/cc" AR_aarch64_apple_darwin="$WRAP/ar" \
  cargo check --target aarch64-apple-darwin -p sugarbun-sys -p sugarbun -p sugarbun-cli -p sugarbun-ffi --all-targets
