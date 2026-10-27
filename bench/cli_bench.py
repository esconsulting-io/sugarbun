#!/usr/bin/env python3
"""CLI benchmark harness: sugarbun against Deno on the same workloads.

Every sample is a fresh process: spawn to exit, timed from the harness, with
peak RSS from wait4. Each case checks that both runtimes printed the same
JSON. Deno is measured twice: uncapped, and inside a cgroup leaf with the
same caps sugarbun applies (128 MiB, 1 CPU), so neither side gets a free
CPU or memory budget the other lacks.

Usually called by bench/run.sh, which builds, sets up the cgroup, and starts
the local HTTPS server. Writes JSON results and a Markdown report.
"""

import argparse
import json
import os
import platform
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
WORKLOADS = ROOT / "workloads"


def sh(*cmd: str) -> str:
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=30).stdout.strip()
    except Exception as e:  # noqa: BLE001
        return f"unavailable ({e})"


def machine() -> dict:
    cpu = next((l.split(":", 1)[1].strip() for l in sh("lscpu").splitlines() if l.startswith("Model name")), platform.processor())
    mem_kb = next((int(l.split()[1]) for l in open("/proc/meminfo") if l.startswith("MemTotal")), 0)
    osr = dict(l.strip().split("=", 1) for l in open("/etc/os-release") if "=" in l)
    return {
        "cpu": cpu,
        "logical_cpus": os.cpu_count(),
        "mem_total_gib": round(mem_kb / 1024 / 1024, 1),
        "kernel": platform.release(),
        "os": osr.get("PRETTY_NAME", "").strip('"'),
        "javascriptcoregtk": sh("pkg-config", "--modversion", "javascriptcoregtk-6.0"),
        "deno": sh(DENO, "--version").splitlines()[0] if DENO else "not installed",
        "rustc": sh("rustc", "--version"),
        "python": platform.python_version(),
        "commit": sh("git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"),
        "virtualized": sh("systemd-detect-virt") or "unknown",
        "date_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }


class Leaf:
    """A cgroup leaf with sugarbun's default caps, for capped Deno runs."""

    def __init__(self, root: str, name: str, memory_mb: int = 128, cpus: int = 1):
        self.path = Path(root) / name
        self.path.mkdir(exist_ok=True)
        (self.path / "memory.max").write_text(str(memory_mb * 1024 * 1024))
        if (self.path / "memory.swap.max").exists():
            (self.path / "memory.swap.max").write_text("0")
        (self.path / "cpu.max").write_text(f"{cpus * 100000} 100000")

    def preexec(self):
        procs = str(self.path / "cgroup.procs")

        def join():
            with open(procs, "w") as f:
                f.write("0")

        return join

    def remove(self):
        try:
            self.path.rmdir()
        except OSError:
            pass


def sample_rss(argv, env, cwd, preexec=None):
    t = time.perf_counter()
    p = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=env, cwd=cwd, preexec_fn=preexec)
    out = p.stdout.read()
    _, status, ru = os.wait4(p.pid, 0)
    wall = time.perf_counter() - t
    p.returncode = os.waitstatus_to_exitcode(status)
    return p.returncode, out.decode(), wall, ru.ru_maxrss * 1024


def summarize(walls, rss):
    walls_ms = sorted(w * 1000 for w in walls)
    n = len(walls_ms)
    return {
        "n": n,
        "median_ms": round(statistics.median(walls_ms), 2),
        "mean_ms": round(statistics.fmean(walls_ms), 2),
        "p95_ms": round(walls_ms[min(n - 1, int(round(0.95 * (n - 1))))], 2),
        "min_ms": round(walls_ms[0], 2),
        "max_ms": round(walls_ms[-1], 2),
        "stdev_ms": round(statistics.stdev(walls_ms), 2) if n > 1 else 0.0,
        "peak_rss_mib_median": round(statistics.median(rss) / 1024 / 1024, 1) if rss else None,
    }


def bench(name, argv, env, cwd, iterations, expect=None, preexec_factory=None, warmup=2, may_fail=False):
    for _ in range(warmup):
        rc, out, _, _ = sample_rss(argv, env, cwd, preexec_factory() if preexec_factory else None)
        if rc != 0 and may_fail:
            why = "killed by SIGKILL (cgroup OOM)" if rc == -9 else f"exit {rc}"
            print(f"  {name:<44} FAILED: {why}", flush=True)
            return {"failed": why}
        if rc != 0:
            raise SystemExit(f"{name}: warmup failed (exit {rc}): {' '.join(argv)}\n{subprocess.run(argv, capture_output=True, text=True, env=env, cwd=cwd).stderr}")
    walls, rss, first = [], [], None
    for _ in range(iterations):
        rc, out, wall, maxrss = sample_rss(argv, env, cwd, preexec_factory() if preexec_factory else None)
        if rc != 0:
            raise SystemExit(f"{name}: run failed (exit {rc})")
        first = first or out.strip()
        walls.append(wall)
        rss.append(maxrss)
    if expect is not None and first != expect:
        raise SystemExit(f"{name}: unexpected output {first!r}, wanted {expect!r}")
    s = summarize(walls, rss)
    s["output"] = first
    print(f"  {name:<44} median {s['median_ms']:>9.2f} ms   p95 {s['p95_ms']:>9.2f} ms   rss {s['peak_rss_mib_median']} MiB", flush=True)
    return s


def deno_entry(tmp: Path, workload: str) -> Path:
    p = tmp / f"deno_{workload}.ts"
    p.write_text(
        f'import tool from "{(WORKLOADS / (workload + ".ts")).as_posix()}";\n'
        "const arg = Deno.args.length ? JSON.parse(Deno.args[0]) : undefined;\n"
        "const value = arg === undefined ? await tool() : await tool(arg);\n"
        "Deno.stdout.writeSync(new TextEncoder().encode(JSON.stringify(value)));\n"
    )
    return p


def main():
    global DENO
    ap = argparse.ArgumentParser()
    ap.add_argument("--sugarbun", required=True)
    ap.add_argument("--run-stats", required=True, help="target/release/examples/run_stats")
    ap.add_argument("--deno", default=None)
    ap.add_argument("--port", type=int, default=8443)
    ap.add_argument("--ca", required=True)
    ap.add_argument("--iterations", type=int, default=30)
    ap.add_argument("--heavy-iterations", type=int, default=10)
    ap.add_argument("--out", required=True)
    a = ap.parse_args()
    DENO = a.deno if a.deno and Path(a.deno).exists() else None
    cgroup = os.environ.get("SUGARBUN_CGROUP")
    if not cgroup:
        raise SystemExit("SUGARBUN_CGROUP is not set; run through bench/run.sh")

    sb = str(Path(a.sugarbun).resolve())
    tmp = Path(tempfile.mkdtemp(prefix="sugarbun-bench-"))
    env = {k: v for k, v in os.environ.items()}
    env_tls = env
    url = f"https://localhost:{a.port}/json"
    fetch_args = json.dumps({"url": url})

    # Pre-bundle the .sugar artifacts once.
    for w in ["hello", "cpu", "json", "fetch"]:
        rc = subprocess.run([sb, "bundle", str(WORKLOADS / f"{w}.ts"), "-o", str(tmp / f"{w}.sugar")], capture_output=True).returncode
        if rc:
            raise SystemExit(f"bundle {w} failed")

    results = {"machine": machine(), "cases": {}, "memory": {}}
    m = results["machine"]
    print(f"machine: {m['cpu']} x{m['logical_cpus']}, {m['mem_total_gib']} GiB, {m['os']}, kernel {m['kernel']}")
    print(f"engines: javascriptcoregtk {m['javascriptcoregtk']}; {m['deno']}")

    N, H = a.iterations, a.heavy_iterations
    cases = [
        ("cold_start_hello_ts", [sb, "run", str(WORKLOADS / "hello.ts")], env, N, "deno_hello", None),
        ("cold_start_hello_sugar", [sb, "run", str(tmp / "hello.sugar")], env, N, "deno_hello", None),
        ("eval_1_plus_1", [sb, "eval", "1 + 1"], env, N, "deno_eval", None),
        ("cpu_primes_2e6", [sb, "run", str(tmp / "cpu.sugar")], env, H, "deno_cpu", None),
        ("json_20k_records_x20", [sb, "run", str(tmp / "json.sugar")], env, H, "deno_json", None),
        ("fetch_round_trip", [sb, "run", str(tmp / "fetch.sugar"), "--args", fetch_args, f"--allow-net=localhost:{a.port}", "--allow-private-net", f"--ca-cert={a.ca}"], env_tls, N, "deno_fetch", fetch_args),
    ]
    deno_argv = {}
    if DENO:
        deno_argv = {
            "deno_hello": [DENO, "run", "--no-prompt", str(deno_entry(tmp, "hello"))],
            "deno_eval": [DENO, "eval", "Deno.stdout.writeSync(new TextEncoder().encode(JSON.stringify(1 + 1)))"],
            "deno_cpu": [DENO, "run", "--no-prompt", str(deno_entry(tmp, "cpu"))],
            "deno_json": [DENO, "run", "--no-prompt", str(deno_entry(tmp, "json"))],
            "deno_fetch": [DENO, "run", "--no-prompt", f"--allow-net=localhost:{a.port}", f"--cert={a.ca}", str(deno_entry(tmp, "fetch")), fetch_args],
        }

    for name, argv, e, iters, deno_key, _ in cases:
        print(f"{name}")
        case = {"sugarbun": bench("sugarbun", argv, e, str(tmp), iters)}
        expect = case["sugarbun"]["output"]
        if DENO:
            case["deno"] = bench("deno (uncapped)", deno_argv[deno_key], env, str(tmp), iters, expect)
            leaf = Leaf(cgroup, f"bench-deno-{os.getpid()}")
            try:
                case["deno_capped"] = bench("deno (128 MiB, 1 CPU cgroup)", deno_argv[deno_key], env, str(tmp), iters, expect, leaf.preexec, may_fail=True)
            finally:
                leaf.remove()
        results["cases"][name] = case

    print("memory (sugarbun worker, via the library's RunStats)")
    for w in ["hello", "cpu", "json", "fetch"]:
        argv = [a.run_stats, str(tmp / f"{w}.sugar")]
        if w == "fetch":
            argv += [fetch_args, f"--allow-net=localhost:{a.port}", "--allow-private-net", f"--ca-cert={a.ca}"]
        peaks, rsss = [], []
        for _ in range(5):
            out = subprocess.run(argv, capture_output=True, text=True, env=dict(env_tls, SUGARBUN_CLI=sb))
            if out.returncode:
                raise SystemExit(f"run_stats {w}: {out.stderr}")
            s = json.loads(out.stdout)
            rsss.append(s["worker_max_rss_bytes"])
            if s["cgroup_memory_peak_bytes"] is not None:
                peaks.append(s["cgroup_memory_peak_bytes"])
        results["memory"][w] = {
            "worker_max_rss_mib_median": round(statistics.median(rsss) / 1024 / 1024, 1),
            "cgroup_memory_peak_mib_median": round(statistics.median(peaks) / 1024 / 1024, 1) if peaks else None,
        }
        print(f"  {w:<8} worker RSS {results['memory'][w]['worker_max_rss_mib_median']} MiB, cgroup memory.peak {results['memory'][w]['cgroup_memory_peak_mib_median']} MiB")

    Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    Path(a.out).write_text(json.dumps(results, indent=2) + "\n")
    print(f"wrote {a.out}")


DENO = None

if __name__ == "__main__":
    main()
