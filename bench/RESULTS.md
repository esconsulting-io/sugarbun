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
| sugarbun commit | 0a72f63 |
| Measured (UTC) | 2026-10-26T22:35:00Z |

Each CLI sample is a fresh process, timed from spawn to exit by the harness. sugarbun runs with its default caps (128 MiB, 1 CPU, 30 s) in a cgroup v2 leaf. Deno is measured uncapped and again inside a cgroup leaf with the same 128 MiB / 1 CPU caps. Deno's module cache is warm (two warm-up runs per case, for both runtimes). Peak RSS comes from `wait4`; for sugarbun that is the larger of the supervisor and the worker, not their sum.

## CLI: spawn to result

| Case | sugarbun median | sugarbun p95 | Deno median | Deno p95 | Deno (capped) median | sugarbun peak RSS | Deno peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Cold start, hello world, `.ts` source (includes the on-the-fly bundle) (n=30) | 15.2 ms | 36.7 ms | 11.0 ms | 12.5 ms | 11.9 ms | 30.4 MiB | 27.7 MiB |
| Cold start, hello world, pre-bundled `.sugar` (n=30) | 13.2 ms | 14.0 ms | 10.7 ms | 11.9 ms | 11.8 ms | 30.5 MiB | 27.7 MiB |
| `eval '1 + 1'` (n=30) | 13.6 ms | 25.9 ms | 13.4 ms | 16.8 ms | 13.8 ms | 30.1 MiB | 30.4 MiB |
| CPU-bound: count primes below 2,000,000 (n=10) | 322.2 ms | 329.1 ms | 302.0 ms | 317.8 ms | 323.4 ms | 36.5 MiB | 33.2 MiB |
| JSON-heavy: 20,000 records, stringify + parse x20 (n=10) | 474.3 ms | 498.8 ms | 466.9 ms | 497.1 ms | failed: killed by SIGKILL (cgroup OOM) | 129.9 MiB | 165.7 MiB |
| One `fetch` round trip through the parent proxy to a local HTTPS server (n=30) | 79.7 ms | 92.0 ms | 80.0 ms | 84.0 ms | 106.8 ms | 32.5 MiB | 35.4 MiB |

## Memory per run (sugarbun worker)

From the library's `RunStats` over 5 runs each (median): `wait4` peak RSS of the worker process, and the worker cgroup's `memory.peak` (which also counts kernel memory charged to the leaf).

| Workload | Worker peak RSS | cgroup memory.peak |
| --- | ---: | ---: |
| hello | 30.4 MiB | 4.6 MiB |
| cpu | 36.6 MiB | 6.0 MiB |
| json | 131.3 MiB | 100.5 MiB |
| fetch | 32.5 MiB | 4.8 MiB |

## In-process (criterion)

`cargo bench -p sugarbun --bench engine`. `engine/*` is JavaScriptCore inside the benchmark process, with no worker. `prepare/*` is the rolldown bundle and the SWC layer 2 pass. `run/*` is the full library `run()`: supervisor, cgroup leaf, worker process.

| Benchmark | Median | Mean |
| --- | ---: | ---: |
| `engine/context_new` | 792.3 µs | 826.0 µs |
| `engine/context_new_eval_1_plus_1` | 1.10 ms | 1.11 ms |
| `engine/cpu_primes_2e6` | 290.13 ms | 289.89 ms |
| `engine/json_20k_records_x20` | 323.50 ms | 322.65 ms |
| `engine/prelude_and_hello` | 2.99 ms | 3.01 ms |
| `prepare/bundle_hello_ts` | 834.8 µs | 842.7 µs |
| `prepare/bundle_json_ts` | 1.06 ms | 1.06 ms |
| `prepare/layer2_check_json_bundle` | 21.0 µs | 21.3 µs |
| `run/hello_sugar_worker` | 11.97 ms | 12.12 ms |
| `run/hello_ts_bundle_and_worker` | 13.22 ms | 13.82 ms |

## Not measured

- macOS. The macOS backend has never been run; there are no macOS numbers.
- A cold OS page cache. Every case had warm-up runs, so binaries and libraries were already in the page cache.
- Deno with a cold module cache, and sugarbun with a bundle cache (sugarbun has none yet, question 41).
