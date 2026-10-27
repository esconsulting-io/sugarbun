# Benchmark results

Measured by running sugarbun and Deno on the machine below. Nothing here is copied from elsewhere.
Reproduce with `bench/run.sh` (see `bench/README.md`). Raw numbers: `bench/results/2026-10-27-x86_64.json`.

## Machine

| | |
| --- | --- |
| CPU | Intel(R) Xeon(R) Processor |
| Logical CPUs | 4 |
| Memory (GiB) | 15.6 |
| OS | Ubuntu 24.04.5 LTS |
| Kernel | 6.12.94+ |
| Virtualization | kvm |
| libjavascriptcoregtk-6.0 | 2.52.6 |
| Deno | deno 2.9.8 (stable, release, x86_64-unknown-linux-gnu) |
| rustc | rustc 1.99.1 (58cf8f9c3 2026-10-13) |
| sugarbun commit | d2c5256 |
| Measured (UTC) | 2026-10-27T02:58:37Z |

Each CLI sample is a fresh process, timed from spawn to exit by the harness. sugarbun runs with its default caps (128 MiB, 1 CPU, 30 s) in a cgroup v2 leaf. Deno is measured uncapped and again inside a cgroup leaf with the same 128 MiB / 1 CPU caps. Deno's module cache is warm (two warm-up runs per case, for both runtimes). Peak RSS comes from `wait4`; for sugarbun that is the larger of the supervisor and the worker, not their sum.

## CLI: spawn to result

| Case | sugarbun median | sugarbun p95 | Deno median | Deno p95 | Deno (capped) median | sugarbun peak RSS | Deno peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold start, hello world, `.ts` source (includes the on-the-fly bundle) (n=30) | 16.0 ms | 38.8 ms | 10.5 ms | 11.3 ms | 11.4 ms | 30.3 MiB | 27.6 MiB |
| Cold start, hello world, pre-bundled `.sugar` (n=30) | 13.9 ms | 15.2 ms | 10.5 ms | 11.4 ms | 11.6 ms | 30.3 MiB | 27.6 MiB |
| `eval '1 + 1'` (n=30) | 13.8 ms | 14.6 ms | 12.5 ms | 13.7 ms | 13.5 ms | 30.0 MiB | 30.3 MiB |
| CPU-bound: count primes below 2,000,000 (n=10) | 321.4 ms | 331.4 ms | 296.8 ms | 300.1 ms | 323.0 ms | 36.3 MiB | 33.3 MiB |
| JSON-heavy: 20,000 records, stringify + parse x20 (n=10) | 453.4 ms | 470.0 ms | 464.1 ms | 484.7 ms | failed: killed by SIGKILL (cgroup OOM) | 134.1 MiB | 168.7 MiB |
| One `fetch` round trip through the parent proxy to a local HTTPS server (n=30) | 84.0 ms | 96.2 ms | 80.9 ms | 84.5 ms | 104.2 ms | 32.3 MiB | 35.4 MiB |

## Memory per run (sugarbun worker)

From the library's `RunStats` over 5 runs each (median): `wait4` peak RSS of the worker process, and the worker cgroup's `memory.peak` (which also counts kernel memory charged to the leaf).

| Workload | Worker peak RSS | cgroup memory.peak |
| --- | ---: | ---: |
| hello | 30.2 MiB | 5.0 MiB |
| cpu | 36.3 MiB | 6.1 MiB |
| json | 115.2 MiB | 84.7 MiB |
| fetch | 32.3 MiB | 5.3 MiB |

## In-process (criterion)

`cargo bench -p sugarbun --bench engine`. `engine/*` is JavaScriptCore inside the benchmark process, with no worker. `prepare/*` is the rolldown bundle and the SWC layer 2 pass. `run/*` is the full library `run()`: supervisor, cgroup leaf, worker process.

| Benchmark | Median | Mean |
| --- | ---: | ---: |
| `engine/context_new` | 794.5 µs | 811.8 µs |
| `engine/context_new_eval_1_plus_1` | 1.07 ms | 1.07 ms |
| `engine/cpu_primes_2e6` | 281.14 ms | 281.22 ms |
| `engine/json_20k_records_x20` | 303.89 ms | 305.90 ms |
| `prepare/bundle_hello_ts` | 797.5 µs | 800.1 µs |
| `prepare/bundle_json_ts` | 1.01 ms | 1.01 ms |
| `prepare/layer2_check_json_bundle` | 19.5 µs | 19.5 µs |
| `run/eval_1_plus_1_worker` | 11.40 ms | 11.69 ms |
| `run/hello_sugar_worker` | 11.63 ms | 11.75 ms |
| `run/hello_ts_bundle_and_worker` | 12.84 ms | 13.08 ms |

## Not measured

- macOS. The macOS backend passes its tests in CI, but no benchmarks have run there.
- A cold OS page cache. Every case had warm-up runs, so binaries and libraries were already in the page cache.
- Deno with a cold module cache, and sugarbun with a bundle cache (sugarbun has none yet, question 41).
