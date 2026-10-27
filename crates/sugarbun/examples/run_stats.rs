//! Run one file through the library and print its result and RunStats as
//! JSON. Used by the benchmark harness for per-run memory.
//!
//!   SUGARBUN_CLI=target/release/sugarbun cargo run --release -p sugarbun --example run_stats -- tool.sugar [args-json] [--allow-net=HOST[:PORT]] [--allow-private-net] [--ca-cert=PEM]

use std::path::PathBuf;

use sugarbun::{Grants, Limits, RunConfig, StderrMode};

fn main() {
    let mut argv = std::env::args().skip(1);
    let path = PathBuf::from(argv.next().expect("path"));
    let mut grants = Grants::default();
    let mut args = None;
    for a in argv {
        if let Some(h) = a.strip_prefix("--allow-net=") {
            grants.add_net_host(h).unwrap();
        } else if let Some(c) = a.strip_prefix("--ca-cert=") {
            grants.add_ca_cert(c).unwrap();
        } else if a == "--allow-private-net" {
            grants.allow_private_net = true;
        } else {
            args = Some(a);
        }
    }
    let config = RunConfig {
        stderr: StderrMode::Capture,
        ..Default::default()
    };
    match sugarbun::run_with(&path, &grants, &Limits::default(), args.as_deref(), &config) {
        Ok(out) => println!(
            "{}",
            serde_json::json!({
                "value": serde_json::from_str::<serde_json::Value>(&out.value_json).unwrap(),
                "wall_ms": out.stats.wall.as_secs_f64() * 1000.0,
                "worker_max_rss_bytes": out.stats.worker_max_rss_bytes,
                "cgroup_memory_peak_bytes": out.stats.cgroup_memory_peak_bytes,
            })
        ),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(e.exit_code());
        }
    }
}
