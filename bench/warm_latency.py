#!/usr/bin/env python3
"""Per-call latency: a cold `sugarbun run --export` per call against warm
calls on one `sugarbun serve` worker.

    scripts/setup-cgroup.sh -- python3 bench/warm_latency.py [--cli target/release/sugarbun] [-n 50]

Cold is spawn to exit of `sugarbun run kit.sugar --export NAME`: the CLI,
the cgroup leaf, the worker process, a fresh context, the call. Warm is the
round trip of one `call` line to `sugarbun serve` (a fresh global context in
the same worker process), and `wall_ms`, the same call timed inside the
supervisor. Both run the example weather toolkit's pure tool
(`convert_temperature`), bundled once.
"""

import argparse
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TOOLKIT = ROOT / "examples" / "toolkits" / "weather" / "weather.ts"
ARGS = {"value": 21}


def stats(xs):
    xs = sorted(xs)
    return {
        "median_ms": round(statistics.median(xs), 2),
        "p90_ms": round(xs[int(len(xs) * 0.9) - 1], 2),
        "min_ms": round(xs[0], 2),
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--cli", default=str(ROOT / "target" / "release" / "sugarbun"))
    ap.add_argument("-n", type=int, default=50)
    a = ap.parse_args()

    with tempfile.TemporaryDirectory() as d:
        sugar = Path(d) / "kit.sugar"
        subprocess.run([a.cli, "bundle", str(TOOLKIT), "--toolkit", "-o", str(sugar)], check=True,
                       stdout=subprocess.DEVNULL)

        cold = []
        for _ in range(a.n):
            t = time.perf_counter()
            out = subprocess.run([a.cli, "run", str(sugar), "--export", "convert_temperature",
                                  "--args", json.dumps(ARGS)], check=True, capture_output=True)
            cold.append((time.perf_counter() - t) * 1000)
        expected = json.loads(out.stdout)

        t = time.perf_counter()
        proc = subprocess.Popen([a.cli, "serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        ready = json.loads(proc.stdout.readline())
        assert ready["ready"], ready
        proc.stdin.write(json.dumps({"op": "load", "path": str(sugar)}) + "\n")
        proc.stdin.flush()
        loaded = json.loads(proc.stdout.readline())
        assert loaded["ok"], loaded
        spawn_ms = (time.perf_counter() - t) * 1000

        warm, inside = [], []
        req = json.dumps({"op": "call", "export": "convert_temperature", "args": ARGS}) + "\n"
        for _ in range(a.n):
            t = time.perf_counter()
            proc.stdin.write(req)
            proc.stdin.flush()
            r = json.loads(proc.stdout.readline())
            warm.append((time.perf_counter() - t) * 1000)
            assert r["ok"] and r["value"] == expected, r
            inside.append(r["wall_ms"])
        proc.stdin.close()
        proc.wait()

    print(json.dumps({
        "calls": a.n,
        "cold_run_per_call": stats(cold),
        "warm_spawn_and_load_once_ms": round(spawn_ms, 2),
        "warm_call_round_trip": stats(warm),
        "warm_call_in_supervisor": stats(inside),
    }, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
