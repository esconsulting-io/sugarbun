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

## Reading the numbers (run of 2026-10-27, commit d2c5256)

This run includes Luke's answers: the worker's channel-reader thread, timers on the job pump, one HTTP agent per fetch so it can be aborted, and `eval` always running in a worker. The library-level cost of a worker run did not move (criterion `run/hello_sugar_worker`: 11.6 ms, against 11.5 ms on the previous run). The CLI numbers are within about a millisecond of the previous run, and Deno moved by a similar amount on the same VM, so treat sub-millisecond differences as noise.

- **Cold start.** sugarbun is about 3.5 ms slower than Deno to a hello-world result (13.9 ms vs 10.5 ms median, `.sugar`). Most of that is two processes plus the cgroup leaf. A sandboxed `eval '1 + 1'` is 13.8 ms (Deno `eval`: 12.5 ms). Through the library, a worker-based eval is 11.4 ms (criterion `run/eval_1_plus_1_worker`).
- **`.ts` vs `.sugar`.** The on-the-fly bundle adds about 2 ms on a tiny tool (16.0 ms vs 13.9 ms). There is no bundle cache (question 41, dropped for v1). A host that runs a tool repeatedly should bundle once and run the `.sugar` file.
- **CPU.** About 8% slower than uncapped Deno (321 ms vs 297 ms). Level with Deno under the same 1-CPU cgroup (323 ms).
- **JSON.** About 2% faster than uncapped Deno (453 ms vs 464 ms). In-process the same workload takes about 304 ms, so the 1-CPU cap costs JavaScriptCore's concurrent GC threads time. Deno under the same 128 MiB cap is OOM-killed on this workload; sugarbun finishes under it.
- **fetch.** Within 4% of Deno (84.0 ms vs 80.9 ms). The time is dominated by the TLS handshake with the local Python server. Each request now gets a fresh agent, which costs about as much as the noise between runs here.

These are one VM's numbers (4 vCPU KVM guest). They are not a budget.
