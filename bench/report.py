#!/usr/bin/env python3
"""Render bench/RESULTS.md from a cli_bench.py JSON file and criterion output.

    python3 bench/report.py bench/results/<file>.json target/criterion > bench/RESULTS.md
"""

import json
import sys
from pathlib import Path

CASE_TITLES = {
    "cold_start_hello_ts": "Cold start, hello world, `.ts` source (includes the on-the-fly bundle)",
    "cold_start_hello_sugar": "Cold start, hello world, pre-bundled `.sugar`",
    "eval_1_plus_1": "`eval '1 + 1'`",
    "cpu_primes_2e6": "CPU-bound: count primes below 2,000,000",
    "json_20k_records_x20": "JSON-heavy: 20,000 records, stringify + parse x20",
    "fetch_round_trip": "One `fetch` round trip through the parent proxy to a local HTTPS server",
}


def criterion_rows(root: Path):
    rows = []
    for est in sorted(root.glob("*/*/new/estimates.json")):
        group, name = est.parts[-4], est.parts[-3]
        e = json.loads(est.read_text())
        rows.append((f"{group}/{name}", e["median"]["point_estimate"], e["mean"]["point_estimate"]))
    return rows


def fmt_ns(ns: float) -> str:
    if ns >= 1e9:
        return f"{ns / 1e9:.3f} s"
    if ns >= 1e6:
        return f"{ns / 1e6:.2f} ms"
    if ns >= 1e3:
        return f"{ns / 1e3:.1f} µs"
    return f"{ns:.0f} ns"


def main():
    data = json.loads(Path(sys.argv[1]).read_text())
    crit = criterion_rows(Path(sys.argv[2])) if len(sys.argv) > 2 else []
    m = data["machine"]
    out = []
    p = out.append
    p("# Benchmark results\n")
    p("Measured by running sugarbun and Deno on the machine below. Nothing here is copied from elsewhere.")
    p("Reproduce with `bench/run.sh` (see `bench/README.md`). Raw numbers: "
      f"`{Path(sys.argv[1]).as_posix()}`.\n")
    p("## Machine\n")
    p("| | |\n| --- | --- |")
    for k, label in [("cpu", "CPU"), ("logical_cpus", "Logical CPUs"), ("mem_total_gib", "Memory (GiB)"), ("os", "OS"),
                     ("kernel", "Kernel"), ("virtualized", "Virtualization"), ("javascriptcoregtk", "libjavascriptcoregtk-6.0"),
                     ("deno", "Deno"), ("rustc", "rustc"), ("commit", "sugarbun commit"), ("date_utc", "Measured (UTC)")]:
        p(f"| {label} | {m.get(k)} |")
    p("")
    p("Each CLI sample is a fresh process, timed from spawn to exit by the harness. sugarbun runs with its "
      "default caps (128 MiB, 1 CPU, 30 s) in a cgroup v2 leaf. Deno is measured uncapped and again inside a "
      "cgroup leaf with the same 128 MiB / 1 CPU caps. Deno's module cache is warm (two warm-up runs per case, "
      "for both runtimes). Peak RSS comes from `wait4`; for sugarbun that is the larger of the supervisor and "
      "the worker, not their sum.\n")
    p("## CLI: spawn to result\n")
    p("| Case | sugarbun median | sugarbun p95 | Deno median | Deno p95 | Deno (capped) median | sugarbun peak RSS | Deno peak RSS |")
    p("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
    for key, case in data["cases"].items():
        s = case["sugarbun"]
        d = case.get("deno")
        dc = case.get("deno_capped")
        dm = f"{d['median_ms']:.1f} ms" if d else "not measured"
        dp = f"{d['p95_ms']:.1f} ms" if d else "not measured"
        dcm = ("failed: " + dc["failed"]) if dc and "failed" in dc else (f"{dc['median_ms']:.1f} ms" if dc else "not measured")
        drss = f"{d['peak_rss_mib_median']} MiB" if d else "not measured"
        p(f"| {CASE_TITLES.get(key, key)} (n={s['n']}) | {s['median_ms']:.1f} ms | {s['p95_ms']:.1f} ms | {dm} | {dp} | {dcm} | "
          f"{s['peak_rss_mib_median']} MiB | {drss} |")
    p("")
    p("## Memory per run (sugarbun worker)\n")
    p("From the library's `RunStats` over 5 runs each (median): `wait4` peak RSS of the worker process, and the "
      "worker cgroup's `memory.peak` (which also counts kernel memory charged to the leaf).\n")
    p("| Workload | Worker peak RSS | cgroup memory.peak |")
    p("| --- | ---: | ---: |")
    for w, v in data["memory"].items():
        p(f"| {w} | {v['worker_max_rss_mib_median']} MiB | {v['cgroup_memory_peak_mib_median']} MiB |")
    p("")
    if crit:
        p("## In-process (criterion)\n")
        p("`cargo bench -p sugarbun --bench engine`. `engine/*` is JavaScriptCore inside the benchmark process, with "
          "no worker. `prepare/*` is the rolldown bundle and the SWC layer 2 pass. `run/*` is the full library "
          "`run()`: supervisor, cgroup leaf, worker process.\n")
        p("| Benchmark | Median | Mean |")
        p("| --- | ---: | ---: |")
        for name, med, mean in crit:
            p(f"| `{name}` | {fmt_ns(med)} | {fmt_ns(mean)} |")
        p("")
    p("## Not measured\n")
    p("- macOS. The macOS backend passes its tests in CI, but no benchmarks have run there.")
    p("- A cold OS page cache. Every case had warm-up runs, so binaries and libraries were already in the page cache.")
    p("- Deno with a cold module cache, and sugarbun with a bundle cache (sugarbun has none yet, question 41).")
    print("\n".join(out))


if __name__ == "__main__":
    main()
