#!/usr/bin/env bash
# Run the public API suite against a wheel installed in the supplied Python.
# Mirror the tests/../../../bench fixture layout in a fresh directory,
# copying only tests and their HTTPS server, then leave the source checkout.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
python=$(command -v "${1:-python3}")
case "$python" in
  /*) ;;
  *) python="$PWD/$python" ;;
esac
suite=$(mktemp -d)
trap 'rm -rf "$suite"' EXIT
mkdir -p "$suite/bindings/python" "$suite/bench"
cp -R "$root/bindings/python/tests" "$suite/bindings/python/tests"
cp "$root/bench/https_server.py" "$suite/bench/"
cd "$suite"
unset SUGARBUN_CLI PYTHONPATH SUGARBUN_CGROUP
export SKIP_NETWORK_TESTS=1
"$python" -c 'import pathlib,sugarbun; assert pathlib.Path(sugarbun.__file__).with_name("_bin").joinpath("sugarbun").is_file(); assert sugarbun.Context().eval("1+1") == 2'
"$python" -m pytest -q bindings/python/tests
cli=$("$python" -c 'import pathlib,sugarbun; print(pathlib.Path(sugarbun.__file__).with_name("_bin") / "sugarbun")')
"$python" "$root/scripts/check-docs.py" --cli "$cli" --python
