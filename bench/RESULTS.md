# Benchmark results

Measured by running sugarbun and Deno on the machine below. Nothing here is copied from elsewhere.
Reproduce with `bench/run.sh` (see `bench/README.md`). Raw numbers: `bench/results/2026-10-26-x86_64.json`.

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
| sugarbun commit | 1c79371 |
| Measured (UTC) | 2026-10-26T23:15:29Z |

Each CLI sample is a fresh process, timed from spawn to exit by the harness. sugarbun runs with its default caps (128 MiB, 1 CPU, 30 s) in a cgroup v2 leaf. Deno is measured uncapped and again inside a cgroup leaf with the same 128 MiB / 1 CPU caps. Deno's module cache is warm (two warm-up runs per case, for both runtimes). Peak RSS comes from `wait4`; for sugarbun that is the larger of the supervisor and the worker, not their sum.

## CLI: spawn to result

| Case | sugarbun median | sugarbun p95 | Deno median | Deno p95 | Deno (capped) median | sugarbun peak RSS | Deno peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold start, hello world, `.ts` source (includes the on-the-fly bundle) (n=30) | 14.6 ms | 15.4 ms | 10.1 ms | 11.6 ms | 10.8 ms | 30.5 MiB | 27.7 MiB |
| Cold start, hello world, pre-bundled `.sugar` (n=30) | 12.8 ms | 13.5 ms | 10.1 ms | 11.0 ms | 10.8 ms | 30.4 MiB | 27.7 MiB |
| `eval '1 + 1'` (n=30) | 12.7 ms | 15.0 ms | 12.0 ms | 13.3 ms | 13.1 ms | 30.1 MiB | 30.5 MiB |
| CPU-bound: count primes below 2,000,000 (n=10) | 316.7 ms | 335.2 ms | 295.2 ms | 298.6 ms | 319.1 ms | 36.4 MiB | 33.4 MiB |
| JSON-heavy: 20,000 records, stringify + parse x20 (n=10) | 433.3 ms | 457.3 ms | 446.2 ms | 464.1 ms | failed: killed by SIGKILL (cgroup OOM) | 128.6 MiB | 165.5 MiB |
| One `fetch` round trip through the parent proxy to a local HTTPS server (n=30) | 79.9 ms | 92.5 ms | 79.9 ms | 82.3 ms | 101.8 ms | 32.5 MiB | 35.4 MiB |

## Memory per run (sugarbun worker)

From the library's `RunStats` over 5 runs each (median): `wait4` peak RSS of the worker process, and the worker cgroup's `memory.peak` (which also counts kernel memory charged to the leaf).

| Workload | Worker peak RSS | cgroup memory.peak |
| --- | ---: | ---: |
| hello | 30.4 MiB | 4.6 MiB |
| cpu | 36.3 MiB | 6.1 MiB |
| json | 136.7 MiB | 105.8 MiB |
| fetch | 32.5 MiB | 5.1 MiB |

## In-process (criterion)

`cargo bench -p sugarbun --bench engine`. `engine/*` is JavaScriptCore inside the benchmark process, with no worker. `prepare/*` is the rolldown bundle and the SWC layer 2 pass. `run/*` is the full library `run()`: supervisor, cgroup leaf, worker process.

| Benchmark | Median | Mean |
| --- | ---: | ---: |
| `engine/context_new` | 775.5 µs | 793.4 µs |
| `engine/context_new_eval_1_plus_1` | 1.02 ms | 1.03 ms |
| `engine/cpu_primes_2e6` | 283.78 ms | 284.23 ms |
| `engine/json_20k_records_x20` | 305.92 ms | 307.26 ms |
| `engine/prelude_and_hello` | 2.94 ms | 2.99 ms |
| `prepare/bundle_hello_ts` | 796.7 µs | 801.2 µs |
| `prepare/bundle_json_ts` | 1.00 ms | 1.01 ms |
| `prepare/layer2_check_json_bundle` | 19.0 µs | 19.1 µs |
| `run/hello_sugar_worker` | 11.54 ms | 11.72 ms |
| `run/hello_ts_bundle_and_worker` | 12.77 ms | 13.17 ms |

## Not measured

- macOS. The macOS backend passes its tests in CI, but no benchmarks have run there.
- A cold OS page cache. Every case had warm-up runs, so binaries and libraries were already in the page cache.
- Deno with a cold module cache, and sugarbun with a bundle cache (sugarbun has none yet, question 41).
