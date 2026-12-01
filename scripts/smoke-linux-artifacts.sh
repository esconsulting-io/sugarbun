#!/usr/bin/env bash
# Exercise downloaded Linux distributions with only runtime dependencies installed.
set -euo pipefail
: "VERSION:?" "TARGET:?" "RUNNER_TEMP:?"
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root/dist"
sha256sum -c ./*.sha256
mkdir -p "$RUNNER_TEMP/cli" "$RUNNER_TEMP/tool"
tar -C "$RUNNER_TEMP/cli" -xzf "sugarbun-$VERSION-$TARGET.tar.gz"
cli="$RUNNER_TEMP/cli/sugarbun-$VERSION-$TARGET/sugarbun"
printf 'export default function () {\n  return "hello from sugarbun";\n}\n' > "$RUNNER_TEMP/tool/hello.ts"
"$cli" --version
"$cli" info
out=$("$cli" run "$RUNNER_TEMP/tool/hello.ts")
echo "run (no cgroup): $out"
[[ "$out" == '"hello from sugarbun"' ]]
if [[ "${1:-}" == --cgroup ]]; then
  "$root/scripts/setup-cgroup.sh" -- "$cli" info | tee "$RUNNER_TEMP/info.json"
  grep -q '"memory_limit":"cgroup"' "$RUNNER_TEMP/info.json"
  out=$("$root/scripts/setup-cgroup.sh" -- "$cli" run "$RUNNER_TEMP/tool/hello.ts")
  echo "run (cgroup): $out"
  [[ "$out" == '"hello from sugarbun"' ]]
fi
python3 -m venv "$RUNNER_TEMP/wheel-venv"
"$RUNNER_TEMP/wheel-venv/bin/pip" install ./*.whl
cd "$RUNNER_TEMP/tool"
"$RUNNER_TEMP/wheel-venv/bin/python" - <<'PY'
import pathlib, sugarbun
bundled = pathlib.Path(sugarbun.__file__).with_name("_bin") / "sugarbun"
assert bundled.is_file(), bundled
print("info:", sugarbun.info())
result = sugarbun.run("hello.ts")
print("run:", result.value)
assert result.value == "hello from sugarbun", result
PY
