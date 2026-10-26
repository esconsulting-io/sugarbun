//! In-process costs, and one full sandboxed run for comparison.
//!
//!   cargo bench -p sugarbun --bench engine
//!
//! The `run/*` group spawns real workers. It needs SUGARBUN_CGROUP and
//! SUGARBUN_CLI (the release `sugarbun` binary), and it is skipped when
//! either is missing. `bench/run.sh` sets both.

use std::path::{Path, PathBuf};
use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};
use sugarbun::engine::Context;
use sugarbun::worker::Embedded;
use sugarbun::{Grants, Limits, RunConfig, StderrMode};

fn workload(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../bench/workloads")
        .join(name)
}

/// The body of a workload's default export, for in-process evaluation.
fn as_expression(name: &str) -> String {
    let artifact = sugarbun::bundle(&workload(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    format!(
        "{}\nglobalThis.__sugarbun_entry.then(m => m.default())",
        artifact.code
    )
}

fn engine(c: &mut Criterion) {
    let mut g = c.benchmark_group("engine");
    g.bench_function("context_new", |b| b.iter(|| Context::new().unwrap()));
    g.bench_function("context_new_eval_1_plus_1", |b| {
        b.iter(|| {
            let ctx = Context::new().unwrap();
            ctx.eval("1 + 1", "b.js").unwrap().to_number()
        })
    });
    g.bench_function("prelude_and_hello", |b| {
        let hello = as_expression("hello.ts");
        b.iter(|| {
            Embedded::new(&Grants::default())
                .unwrap()
                .eval(&hello)
                .unwrap()
        })
    });
    g.sample_size(10).measurement_time(Duration::from_secs(20));
    let cpu = as_expression("cpu.ts");
    g.bench_function("cpu_primes_2e6", |b| {
        b.iter(|| {
            Embedded::new(&Grants::default())
                .unwrap()
                .eval(&cpu)
                .unwrap()
        })
    });
    let json = as_expression("json.ts");
    g.bench_function("json_20k_records_x20", |b| {
        b.iter(|| {
            Embedded::new(&Grants::default())
                .unwrap()
                .eval(&json)
                .unwrap()
        })
    });
    g.finish();
}

fn prepare(c: &mut Criterion) {
    let mut g = c.benchmark_group("prepare");
    g.bench_function("bundle_hello_ts", |b| {
        b.iter(|| sugarbun::bundle(&workload("hello.ts")).unwrap())
    });
    g.bench_function("bundle_json_ts", |b| {
        b.iter(|| sugarbun::bundle(&workload("json.ts")).unwrap())
    });
    let code = sugarbun::bundle(&workload("json.ts")).unwrap();
    g.bench_function("layer2_check_json_bundle", |b| {
        b.iter(|| {
            sugarbun::prepare::check_script(&code.code, code.source_map.as_deref(), &mut |_| {})
                .unwrap()
        })
    });
    g.finish();
}

fn run(c: &mut Criterion) {
    let (Some(_), Some(cli)) = (
        std::env::var_os("SUGARBUN_CGROUP"),
        std::env::var_os("SUGARBUN_CLI"),
    ) else {
        eprintln!("run/*: skipped (set SUGARBUN_CGROUP and SUGARBUN_CLI)");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let sugar = dir.path().join("hello.sugar");
    std::fs::write(
        &sugar,
        sugarbun::bundle(&workload("hello.ts")).unwrap().to_bytes(),
    )
    .unwrap();
    let config = RunConfig {
        worker_exe: Some(PathBuf::from(cli)),
        stderr: StderrMode::Capture,
        ..Default::default()
    };
    let mut g = c.benchmark_group("run");
    g.bench_function("hello_sugar_worker", |b| {
        b.iter(|| {
            sugarbun::run_with(
                &sugar,
                &Grants::default(),
                &Limits::default(),
                None,
                &config,
            )
            .unwrap()
        })
    });
    g.bench_function("hello_ts_bundle_and_worker", |b| {
        b.iter(|| {
            sugarbun::run_with(
                &workload("hello.ts"),
                &Grants::default(),
                &Limits::default(),
                None,
                &config,
            )
            .unwrap()
        })
    });
    g.finish();
}

criterion_group!(benches, engine, prepare, run);
criterion_main!(benches);
