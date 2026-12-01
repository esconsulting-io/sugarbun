//! System resolver fault injection; no external DNS or HTTP request is made.
use std::process::Command;
use std::time::{Duration, Instant};

#[test]
fn stuck_system_dns_does_not_delay_cli_timeout_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("dns-delay.so");
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/faults/dns-delay.c");
    let mut compiler = Command::new("cc");
    compiler.arg(if cfg!(target_os = "macos") {
        "-dynamiclib"
    } else {
        "-shared"
    });
    compiler.args(["-fPIC", "-o"]).arg(&library).arg(source);
    if cfg!(target_os = "linux") {
        compiler.arg("-ldl");
    }
    assert!(compiler.status().unwrap().success());
    // macOS validates a newly linked large binary on first launch with DYLD
    // injection. Warm that loader path before measuring resolver teardown.
    let injection = if cfg!(target_os = "macos") {
        "DYLD_INSERT_LIBRARIES"
    } else {
        "LD_PRELOAD"
    };
    assert!(
        Command::new(env!("CARGO_BIN_EXE_sugarbun"))
            .env(injection, &library)
            .args(["eval", "1+1"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let marker = dir.path().join("entered");
    for _ in 0..3 {
        let _ = std::fs::remove_file(&marker);
        let started = Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_sugarbun"))
            .env(
                if cfg!(target_os = "macos") {
                    "DYLD_INSERT_LIBRARIES"
                } else {
                    "LD_PRELOAD"
                },
                &library,
            )
            .env("SUGARBUN_DNS_MARKER", &marker)
            .args([
                "eval",
                "fetch('https://sugarbun-audit.invalid/')",
                "--allow-net=sugarbun-audit.invalid",
                "--timeout-s=0.5",
            ])
            .output()
            .unwrap();
        assert!(
            marker.exists(),
            "fault injection did not reach system resolver"
        );
        assert_eq!(
            out.status.code(),
            Some(4),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "DNS cleanup took {:?}",
            started.elapsed()
        );
    }
}
