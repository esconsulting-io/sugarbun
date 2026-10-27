//! H2 from the PR #2 security review: the guest's stdout and stderr were
//! buffered in the host without a cap (~1.1 GiB of stderr and 2.3 GiB of
//! host RSS in five seconds). Both are now capped and read continuously.

mod common;
use common::*;

const MIB: usize = 1024 * 1024;

/// Run the CLI and return (exit code, stdout, stderr, the CLI's peak RSS).
// Reaped with wait4 (for its rusage), which clippy cannot see.
#[allow(clippy::zombie_processes)]
fn run_measured(dir: &std::path::Path, args: &[&str]) -> (i32, Vec<u8>, Vec<u8>, u64) {
    use std::io::Read;
    require_cgroup();
    let mut child = std::process::Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t = std::thread::spawn(move || {
        let mut b = Vec::new();
        out.read_to_end(&mut b).unwrap();
        b
    });
    let mut e = Vec::new();
    err.read_to_end(&mut e).unwrap();
    let o = t.join().unwrap();
    let mut status = 0;
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::wait4(child.id() as i32, &mut status, 0, &mut ru) };
    let unit = if cfg!(target_os = "linux") { 1024 } else { 1 };
    // `ru` includes the worker (reaped by the CLI); the larger of the two.
    (libc::WEXITSTATUS(status), o, e, ru.ru_maxrss as u64 * unit)
}

#[test]
fn review_poc_console_flood_is_capped() {
    // The original PoC: `for(;;) console.log("x".repeat(1<<20))` for 5 s.
    let t = Tool::new();
    let (code, out, err, rss) = run_measured(
        &t.path(),
        &[
            "eval",
            r#"for(;;) console.log("x".repeat(1<<20))"#,
            "--timeout-s=5",
        ],
    );
    assert_eq!(
        code,
        4,
        "{}",
        String::from_utf8_lossy(&err[err.len().saturating_sub(300)..])
    );
    assert!(out.is_empty());
    assert!(err.len() <= MIB + 4096, "stderr was {} bytes", err.len());
    let text = String::from_utf8_lossy(&err);
    assert!(
        text.contains("bytes of stderr truncated]"),
        "no truncation marker"
    );
    assert!(
        text.ends_with("error: the run hit its wall-clock limit and was killed\n"),
        "the CLI's own error is last"
    );
    // Before the fix the host held every byte (2.3 GiB in five seconds).
    assert!(rss < 400 * MIB as u64, "peak RSS {} MiB", rss / MIB as u64);
}

#[test]
fn stdout_over_the_cap_is_a_limit_failure() {
    let t = Tool::new();
    t.file("big.js", "export default () => 'x'.repeat(2 * 1024 * 1024)");
    t.run(&["run", "big.js"])
        .fails_with(4, "over the 1048576-byte cap");
    t.file("ok.js", "export default () => 'x'.repeat(1000)");
    assert_eq!(t.run(&["run", "ok.js"]).ok().len(), 1002);
    t.run(&["run", "ok.js", "--max-stdout-bytes=500"])
        .fails_with(4, "over the 500-byte cap");
    assert_eq!(
        t.run(&["run", "ok.js", "--max-stdout-bytes=1002"])
            .ok()
            .len(),
        1002
    );
    t.run(&["eval", "'x'.repeat(100)", "--max-stdout-bytes=50"])
        .fails_with(4, "over the 50-byte cap");
    t.run(&["run", "ok.js", "--max-stdout-bytes=1"])
        .fails_with(2, "at least 16");
}

#[test]
fn a_huge_result_is_killed_as_soon_as_it_passes_the_cap() {
    // A tool that writes its result slowly still dies at the cap, not at
    // the deadline.
    let t = Tool::new();
    t.file(
        "big.js",
        "export default () => 'x'.repeat(64 * 1024 * 1024)",
    );
    let r = t.run(&["run", "big.js", "--memory-mb=512", "--timeout-s=30"]);
    r.fails_with(4, "over the 1048576-byte cap");
    assert!(r.elapsed.as_secs() < 20, "took {:?}", r.elapsed);
}

#[test]
fn stderr_keeps_head_and_tail_with_a_marker() {
    let t = Tool::new();
    t.file(
        "noisy.js",
        "export default () => { for (let i = 0; i < 20000; i++) console.log('line ' + i); throw new Error('the real error'); }",
    );
    let r = t.run(&["run", "noisy.js", "--max-stderr-bytes=2000"]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stdout.is_empty());
    assert!(
        r.stderr.starts_with("line 0\nline 1\n"),
        "{}",
        &r.stderr[..100]
    );
    assert!(
        r.stderr.contains("bytes of stderr truncated]"),
        "{}",
        r.stderr
    );
    // The guest's error is at the end, so it survives truncation.
    assert!(r.stderr.contains("Error: the real error"), "{}", r.stderr);
    assert!(r.stderr.len() < 2000 + 200, "{} bytes", r.stderr.len());
    // Under the cap, nothing is touched.
    let r = t.run(&["run", "noisy.js"]);
    assert!(!r.stderr.contains("truncated]"));
    assert!(r.stderr.contains("line 19999\n"));
}

#[test]
fn the_worker_never_stalls_on_a_full_pipe() {
    // 8 MiB of logs, then a result: the parent keeps draining both pipes.
    let t = Tool::new();
    t.file(
        "drain.js",
        "export default () => { const s = 'y'.repeat(64 * 1024); for (let i = 0; i < 128; i++) console.log(s); return 'finished'; }",
    );
    let r = t.run(&["run", "drain.js", "--timeout-s=20"]);
    assert_eq!(r.ok(), "\"finished\"");
    assert!(r.elapsed.as_secs() < 10, "took {:?}", r.elapsed);
    assert!(r.stderr.len() <= MIB + 4096);
}
