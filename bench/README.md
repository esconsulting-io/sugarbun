# Benchmarks

`bench/run.sh` reproduces everything in [RESULTS.md](RESULTS.md):

```bash
bench/run.sh          # about 5 minutes: criterion, then the CLI harness
QUICK=1 bench/run.sh  # fewer iterations, for a smoke test
```

It builds release binaries, starts `https_server.py` on `localhost:8443` with a throwaway CA, creates the delegated cgroup (`scripts/setup-cgroup.sh`, sudo once), and runs:

- `cargo bench -p sugarbun --bench engine` (criterion). In-process engine costs, the rolldown bundle, the SWC pass, and a full library `run()` through a worker.
- `cli_bench.py`. Spawn-to-result timings for sugarbun and Deno on the same workloads, peak RSS, and the worker's memory from `RunStats`. Deno is found on `PATH` or at `~/.deno/bin/deno`. Without it, the Deno columns say "not measured".
- `report.py`, which renders `RESULTS.md` from the JSON in `results/` and criterion's estimates.

The workloads live in `workloads/`: hello world, a CPU-bound prime count, JSON stringify/parse over 20,000 records, and one fetch. The harness checks that sugarbun and Deno print the same JSON for each.

## Reading the numbers (run of 2026-10-26, commit 1c79371)

- **Cold start.** sugarbun is about 2.7 ms slower than Deno to a hello-world result (12.8 ms vs 10.1 ms median, `.sugar`). Most of that is two processes plus the cgroup leaf. In-process, the context plus prelude is about 3 ms (criterion `engine/prelude_and_hello`). The full library `run()` is about 11.5 ms.
- **`.ts` vs `.sugar`.** The on-the-fly bundle adds about 1.8 ms on a tiny tool (14.6 ms vs 12.8 ms). That will grow with `npm ci` for a tool with dependencies, since there is no bundle cache yet.
- **CPU.** About 7% slower than uncapped Deno (317 ms vs 295 ms). Level with Deno under the same 1-CPU cgroup (319 ms).
- **JSON.** About 3% faster than uncapped Deno (433 ms vs 446 ms). In-process the same workload takes about 306 ms, so the 1-CPU cap costs JavaScriptCore's concurrent GC threads time. Deno under the same 128 MiB cap is OOM-killed on this workload; sugarbun finishes under it.
- **fetch.** Level with Deno (79.9 ms each). The time is dominated by the TLS handshake with the local Python server, not by the frame hop through the parent.

These are one VM's numbers (4 vCPU KVM guest). They are not a budget.
