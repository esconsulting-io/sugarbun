//! Wall clock, memory, and the fail-closed cgroup rule.

mod common;
use common::*;

#[test]
fn infinite_loop_is_killed_at_the_deadline() {
    let t = Tool::new();
    t.file(
        "loop.js",
        "export default function () { console.log('spinning'); for (;;) {} }",
    );
    let r = t.run(&["run", "loop.js", "--timeout-s=1"]);
    r.fails_with(4, "wall-clock limit");
    assert!(r.stderr.contains("spinning"));
    assert!(
        r.elapsed.as_secs_f64() >= 1.0 && r.elapsed.as_secs_f64() < 3.0,
        "took {:?}",
        r.elapsed
    );
}

#[test]
fn fractional_timeout() {
    let t = Tool::new();
    t.file("loop.js", "export default function () { for (;;) {} }");
    let r = t.run(&["run", "loop.js", "--timeout-s=0.3"]);
    r.fails_with(4, "wall-clock limit");
    assert!(r.elapsed.as_secs_f64() < 2.0, "took {:?}", r.elapsed);
}

#[test]
fn top_level_loop_is_killed_too() {
    let t = Tool::new();
    // An empty `while (true) {}` is dropped by the bundler's tree shaking.
    t.file(
        "tl.js",
        "let n = 0;\nwhile (true) { n++; globalThis.n = n; }\nexport default () => n;",
    );
    t.run(&["run", "tl.js", "--timeout-s=1"])
        .fails_with(4, "wall-clock limit");
}

#[test]
fn eval_is_capped() {
    let t = Tool::new();
    t.run(&["eval", "for(;;){}", "--timeout-s=0.5"])
        .fails_with(4, "wall-clock limit");
}

#[test]
fn memory_bomb_is_killed_by_the_cgroup() {
    let t = Tool::new();
    t.file("mem.js", "export default function () { const a = []; for (;;) a.push(new Array(1e5).fill(Math.random())); }");
    let r = t.run(&["run", "mem.js", "--memory-mb=64", "--timeout-s=20"]);
    r.fails_with(4, "memory limit");
    assert!(r.elapsed.as_secs_f64() < 10.0, "took {:?}", r.elapsed);
}

#[test]
#[cfg(target_os = "linux")]
fn string_bomb_is_killed_by_the_cgroup() {
    let t = Tool::new();
    t.file("s.js", "export default function () { let s = 'x'; const keep = []; for (;;) { s = s + s; keep.push(s + '!'); } }");
    let r = t.run(&["run", "s.js", "--memory-mb=64", "--timeout-s=20"]);
    // JavaScriptCore may throw a RangeError (string too long) before the cap.
    assert!(r.code == 4 || r.code == 1, "{}", r.stderr);
    assert!(r.stdout.is_empty());
}

#[test]
fn small_work_fits_under_a_small_cap() {
    let t = Tool::new();
    t.file(
        "ok.js",
        "export default () => Array.from({ length: 1000 }, (_, i) => i).reduce((a, b) => a + b)",
    );
    assert_eq!(t.run(&["run", "ok.js", "--memory-mb=48"]).ok(), "499500");
}

#[test]
fn never_settling_promise_fails_instead_of_hanging() {
    let t = Tool::new();
    t.file("never.js", "export default () => new Promise(() => {})");
    let r = t.run(&["run", "never.js"]);
    r.fails_with(1, "never settled");
    assert!(r.elapsed.as_secs_f64() < 5.0);
}

#[test]
#[cfg(target_os = "linux")]
fn cgroup_is_cleaned_up() {
    let t = Tool::new();
    t.file("ok.js", "export default () => 1");
    t.run(&["run", "ok.js"]).ok();
    t.file("loop.js", "export default function () { for (;;) {} }");
    t.run(&["run", "loop.js", "--timeout-s=0.3"]);
    let root = std::env::var("SUGARBUN_CGROUP").unwrap();
    // Leaves are named run-<supervisor pid>-<n>; the supervisors here are gone.
    let mine: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("run-"))
        .filter(|n| {
            let pid: u32 = n
                .split('-')
                .nth(1)
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            !std::path::Path::new(&format!("/proc/{pid}")).exists()
        })
        .collect();
    assert!(mine.is_empty(), "stale leaves: {mine:?}");
}

#[cfg(target_os = "linux")]
fn without_cgroup(t: &Tool, args: &[&str]) -> std::process::Output {
    std::process::Command::new(BIN)
        .args(args)
        .current_dir(t.dir.path())
        .env_remove("SUGARBUN_CGROUP")
        .output()
        .unwrap()
}

#[test]
#[cfg(target_os = "linux")]
fn no_cgroup_falls_back_to_the_watchdog() {
    let t = Tool::new();
    t.file("ok.js", "export default () => 1");
    t.file(
        "hog.js",
        "export default () => { const k = []; for (;;) k.push(new Array(1 << 16).fill(7)); }",
    );
    t.file(
        "fifty.js",
        "export default () => { const k = []; for (let i = 0; i < 100; i++) k.push(new Array(1 << 16).fill(i)); return k.length; }",
    );
    t.file("spin.js", "export default () => { for (;;) {} }");
    let out = without_cgroup(&t, &["run", "ok.js"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.stdout, b"1");
    let out = without_cgroup(&t, &["run", "fifty.js", "--memory-mb=96"]);
    assert_eq!(
        out.stdout,
        b"100",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = without_cgroup(&t, &["run", "hog.js", "--memory-mb=64", "--timeout-s=20"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&out.stderr).contains("memory limit"));
    let out = without_cgroup(&t, &["run", "spin.js", "--timeout-s=1"]);
    assert_eq!(out.status.code(), Some(4));
    let info: serde_json::Value =
        serde_json::from_slice(&without_cgroup(&t, &["info"]).stdout).unwrap();
    assert_eq!(info["memory_limit"], "watchdog");
    assert_eq!(info["cgroup"], serde_json::Value::Null);
    let info = sugarbun(&["info"], t.dir.path(), &[]).json();
    assert_eq!(info["memory_limit"], "cgroup");
    assert!(info["cgroup"].is_string());
}

#[test]
#[cfg(target_os = "linux")]
fn unusable_cgroup_fails_closed() {
    let t = Tool::new();
    t.file("ok.js", "export default () => 1");
    let out = std::process::Command::new(BIN)
        .args(["run", "ok.js"])
        .current_dir(t.dir.path())
        .env("SUGARBUN_CGROUP", t.dir.path())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5));
    assert!(out.stdout.is_empty());
}

/// The backstop for a killed supervisor on every platform: the worker exits
/// as soon as its fd 3 channel to the parent closes, even mid-spin.
#[test]
fn worker_exits_when_its_parent_channel_closes() {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;
    use std::os::unix::process::CommandExt;

    let (mut parent, child) = UnixStream::pair().unwrap();
    let child_fd = child.as_raw_fd();
    let mut cmd = std::process::Command::new(BIN);
    cmd.arg("--worker")
        .env_clear()
        .stderr(std::process::Stdio::piped());
    unsafe {
        cmd.pre_exec(move || {
            if libc::dup2(child_fd, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut worker = cmd.spawn().unwrap();
    drop(child);
    let init = sugarbun::protocol::Init {
        mode: sugarbun::protocol::Mode::Eval,
        code: "for (;;) {}".into(),
        source_url: "sugarbun:eval".into(),
        source_map: None,
        args: None,
        export: None,
        env: vec![],
        read_prefixes: vec![],
        write_prefixes: vec![],
        max_body: sugarbun::protocol::MAX_BODY,
    };
    parent
        .write_all(&sugarbun::protocol::encode(&init, &[]))
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(
        worker.try_wait().unwrap().is_none(),
        "the worker should still be spinning"
    );
    drop(parent);
    let t = std::time::Instant::now();
    let status = loop {
        if let Some(s) = worker.try_wait().unwrap() {
            break s;
        }
        assert!(
            t.elapsed().as_secs() < 3,
            "the worker outlived its parent channel"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(status.code(), Some(sugarbun::worker::EXIT_ORPHANED));
}
