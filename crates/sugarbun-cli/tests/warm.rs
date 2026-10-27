//! Warm workers through `sugarbun serve`: one worker process reused for one
//! bundle, a fresh global context for every call.

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use serde_json::{Value, json};

const STATEFUL: &str = r#"
let calls = 0;

export function bump() {
  calls += 1;
  globalThis.leaked = (globalThis.leaked ?? 0) + 1;
  console.log(`{"ok":true,"value":"not the protocol"}`);
  console.error("call", calls);
  return { calls, leaked: globalThis.leaked };
}

export function peek() {
  return { calls, leaked: globalThis.leaked ?? null, timers: typeof globalThis.pendingTimer };
}

export function arm() {
  globalThis.pendingTimer = setTimeout(() => { globalThis.fired = true; }, 10);
  Promise.resolve().then(() => { globalThis.microtask = true; });
  return "armed";
}

export function fired() {
  return { fired: globalThis.fired ?? false, microtask: globalThis.microtask ?? false };
}

export function spin() {
  for (;;) {}
}

export function fail(message: string) {
  console.log("before the throw");
  throw new RangeError(message);
}

export function env(name: string) {
  return sugarbun.env.get(name);
}

export function big(n: number) {
  return "x".repeat(n);
}

export function hog() {
  const keep = [];
  for (;;) keep.push(new Array(1 << 20).fill(7));
}

export function nap(ms: number) {
  return new Promise((r) => setTimeout(() => r(ms), ms));
}
"#;

struct Serve {
    child: Child,
    stdin: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
    worker_pid: i32,
}

impl Serve {
    fn start(dir: &std::path::Path, flags: &[&str]) -> Serve {
        require_cgroup();
        let mut child = Command::new(BIN)
            .arg("serve")
            .args(flags)
            .current_dir(dir)
            .env("SUGARBUN_TEST_TOKEN", "tok")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut first = String::new();
        out.read_line(&mut first).unwrap();
        let ready: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(ready["ready"], true, "{first}");
        let worker_pid = ready["worker_pid"].as_i64().unwrap() as i32;
        Serve {
            child,
            stdin,
            out,
            worker_pid,
        }
    }

    fn send(&mut self, req: Value) -> Value {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    fn call(&mut self, export: &str, args: Value) -> Value {
        self.send(json!({"op": "call", "export": export, "args": args, "timeout_s": 10}))
    }

    fn value(&mut self, export: &str, args: Value) -> Value {
        let r = self.call(export, args);
        assert_eq!(r["ok"], true, "{r}");
        r["value"].clone()
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Alive and not a zombie.
fn running(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => !stat
            .rsplit_once(')')
            .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
        Err(_) => cfg!(target_os = "macos") && unsafe { libc::kill(pid, 0) } == 0,
    }
}

fn gone_within(pid: i32, limit: Duration) -> bool {
    let t = Instant::now();
    while t.elapsed() < limit {
        if !running(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn kit() -> Tool {
    let t = Tool::new();
    t.file("kit.ts", STATEFUL);
    t.file("other.ts", "export function other() { return 1 }\n");
    let r = t.run(&["bundle", "kit.ts", "--toolkit", "-o", "kit.sugar"]);
    r.ok();
    t
}

fn loaded(t: &Tool, flags: &[&str]) -> Serve {
    let mut s = Serve::start(&t.path(), flags);
    let r = s.send(json!({"op": "load", "path": "kit.sugar"}));
    assert_eq!(r["ok"], true, "{r}");
    assert!(r["hash"].as_str().unwrap().len() == 64);
    s
}

#[test]
fn one_process_many_calls_no_state_carried_over() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    for _ in 0..3 {
        let r = s.call("bump", json!({}));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["value"], json!({"calls": 1, "leaked": 1}));
        // console output comes back with the call and never on the protocol.
        assert_eq!(
            r["stderr"],
            "{\"ok\":true,\"value\":\"not the protocol\"}\ncall 1\n"
        );
    }
    assert_eq!(
        s.value("peek", json!({})),
        json!({"calls": 0, "leaked": null, "timers": "undefined"})
    );
    // A timer and a microtask left behind by one call do not run in the next.
    assert_eq!(s.value("arm", json!({})), json!("armed"));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        s.value("fired", json!({})),
        json!({"fired": false, "microtask": false})
    );
    assert!(running(s.worker_pid));
}

#[test]
fn guest_errors_keep_the_worker() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    let r = s.call("fail", json!({"message": "nope"}));
    assert_eq!(r["ok"], false);
    assert_eq!(r["exit_code"], 1);
    assert_eq!(r["alive"], true);
    assert!(
        r["error"].as_str().unwrap().contains("RangeError: nope"),
        "{r}"
    );
    assert!(r["error"].as_str().unwrap().contains("kit.ts:"), "{r}");
    assert_eq!(r["stderr"], "before the throw\n");
    assert_eq!(s.value("bump", json!({})), json!({"calls": 1, "leaked": 1}));
}

#[test]
fn a_timeout_kills_the_worker() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    let pid = s.worker_pid;
    let started = Instant::now();
    let r = s.send(json!({"op": "call", "export": "spin", "args": {}, "timeout_s": 0.5}));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(r["ok"], false);
    assert_eq!(r["exit_code"], 4, "{r}");
    assert_eq!(r["alive"], false);
    assert!(r["error"].as_str().unwrap().contains("wall-clock"), "{r}");
    assert!(gone_within(pid, Duration::from_secs(2)));
    // serve answers, then exits: the worker is not coming back.
    assert_eq!(s.child.wait().unwrap().code(), Some(0));
}

#[test]
fn a_slow_call_under_its_timeout_is_fine_and_the_deadline_is_per_call() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    for _ in 0..3 {
        let r =
            s.send(json!({"op": "call", "export": "nap", "args": {"ms": 300}, "timeout_s": 0.6}));
        assert_eq!(r["value"], 300, "{r}");
    }
}

#[test]
fn a_bound_worker_refuses_another_bundle() {
    let t = kit();
    t.run(&["bundle", "other.ts", "--toolkit", "-o", "other.sugar"])
        .ok();
    let mut s = loaded(&t, &[]);
    // The same bundle again is fine.
    assert_eq!(
        s.send(json!({"op": "load", "path": "kit.sugar"}))["ok"],
        true
    );
    for req in [
        json!({"op": "load", "path": "other.sugar"}),
        json!({"op": "load", "path": "other.ts"}),
        json!({"op": "load", "source": "export function z() {}"}),
    ] {
        let r = s.send(req);
        assert_eq!(r["ok"], false);
        assert_eq!(r["exit_code"], 2);
        assert!(
            r["error"].as_str().unwrap().contains("bound to bundle"),
            "{r}"
        );
    }
    assert_eq!(s.value("bump", json!({})), json!({"calls": 1, "leaked": 1}));
    // other.ts's export is not callable here.
    let r = s.call("other", json!({}));
    assert_eq!(r["exit_code"], 2);
}

#[test]
fn calls_before_load_and_unknown_exports_are_usage_errors() {
    let t = kit();
    let mut s = Serve::start(&t.path(), &[]);
    let r = s.call("bump", json!({}));
    assert_eq!(
        (r["exit_code"].as_i64(), r["alive"].as_bool()),
        (Some(2), Some(true))
    );
    assert!(r["error"].as_str().unwrap().contains("load a bundle"));
    let r = s.send(json!({"op": "load", "path": "plain.sugar"}));
    assert_eq!(r["ok"], false);
    t.run(&["bundle", "kit.ts", "-o", "plain.sugar"]).ok();
    let r = s.send(json!({"op": "load", "path": "plain.sugar"}));
    assert!(
        r["error"].as_str().unwrap().contains("no toolkit metadata"),
        "{r}"
    );
    s.send(json!({"op": "load", "path": "kit.sugar"}));
    let r = s.call("nope", json!({}));
    assert!(
        r["error"].as_str().unwrap().contains("no tool export"),
        "{r}"
    );
    let r = s.call("fail", json!({}));
    assert!(
        r["error"].as_str().unwrap().contains("needs the parameter"),
        "{r}"
    );
    let r = s.send(json!({"op": "dance"}));
    assert_eq!(r["exit_code"], 2);
    let r = s.send(json!({"op": "call", "export": "bump", "allow_net": ["*"]}));
    assert_eq!(r["exit_code"], 2);
}

#[test]
fn grants_are_per_call() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    let with = s.send(json!({"op": "call", "export": "env", "args": {"name": "SUGARBUN_TEST_TOKEN"}, "allow_env": ["SUGARBUN_TEST_TOKEN"]}));
    assert_eq!(with["value"], "tok", "{with}");
    let without = s.call("env", json!({"name": "SUGARBUN_TEST_TOKEN"}));
    assert_eq!(without["value"], Value::Null, "{without}");
}

#[test]
fn output_caps_apply_per_call() {
    let t = kit();
    let mut s = loaded(&t, &["--max-stdout-bytes=64", "--max-stderr-bytes=32"]);
    let r = s.call("big", json!({"n": 100}));
    assert_eq!(
        (r["exit_code"].as_i64(), r["alive"].as_bool()),
        (Some(4), Some(true))
    );
    assert!(r["error"].as_str().unwrap().contains("64-byte cap"), "{r}");
    assert_eq!(s.value("big", json!({"n": 10})), json!("xxxxxxxxxx"));
    let r = s.call("bump", json!({}));
    let stderr = r["stderr"].as_str().unwrap();
    assert!(stderr.contains("bytes of stderr truncated"), "{stderr}");
}

#[test]
fn a_memory_blowup_kills_the_worker() {
    let t = kit();
    let mut s = loaded(&t, &["--memory-mb=64"]);
    let pid = s.worker_pid;
    let r = s.send(json!({"op": "call", "export": "hog", "args": {}, "timeout_s": 20}));
    assert_eq!(r["ok"], false);
    assert_eq!(r["alive"], false, "{r}");
    assert_eq!(r["exit_code"], 4, "{r}");
    assert!(r["error"].as_str().unwrap().contains("memory"), "{r}");
    assert!(gone_within(pid, Duration::from_secs(2)));
}

#[test]
fn the_worker_exits_when_its_owner_dies() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    assert_eq!(s.value("bump", json!({})), json!({"calls": 1, "leaked": 1}));
    let pid = s.worker_pid;
    unsafe { libc::kill(s.child.id() as i32, libc::SIGKILL) };
    let _ = s.child.wait();
    assert!(
        gone_within(pid, Duration::from_secs(3)),
        "the worker outlived serve"
    );
}

#[test]
fn closing_stdin_closes_the_worker() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    let pid = s.worker_pid;
    drop(s.stdin.take());
    assert_eq!(s.child.wait().unwrap().code(), Some(0));
    assert!(gone_within(pid, Duration::from_secs(2)));
}

#[test]
fn sigterm_to_serve_takes_the_worker_down() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    let pid = s.worker_pid;
    unsafe { libc::kill(s.child.id() as i32, libc::SIGTERM) };
    let status = s.child.wait().unwrap();
    assert_eq!(status.code(), Some(128 + libc::SIGTERM));
    assert!(gone_within(pid, Duration::from_secs(2)));
}

#[test]
fn load_from_source_text() {
    let t = Tool::new();
    let mut s = Serve::start(&t.path(), &[]);
    let r = s.send(json!({"op": "load", "source": "/** Hi. */\nexport function hi(name: string) { return `hi ${name}` }", "name": "kit.ts"}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["tools"][0]["description"], "Hi.");
    assert_eq!(s.value("hi", json!({"name": "x"})), json!("hi x"));
    let r =
        s.send(json!({"op": "load", "source": "import x from 'lodash';\nexport function f() {}"}));
    assert_eq!(r["exit_code"], 3);
}

/// Prints cold (a fresh `sugarbun run` per call) and warm (`serve`, one
/// worker) per-call latency. `cargo test --release -p sugarbun-cli --test
/// warm latency -- --ignored --nocapture`
#[test]
#[ignore]
fn latency() {
    let t = kit();
    let n = 30;
    let mut cold = Vec::new();
    for _ in 0..n {
        let started = Instant::now();
        t.run(&["run", "kit.sugar", "--export", "peek", "--args", "{}"])
            .ok();
        cold.push(started.elapsed());
    }
    let spawn_started = Instant::now();
    let mut s = loaded(&t, &[]);
    let spawn = spawn_started.elapsed();
    let mut warm = Vec::new();
    let mut inside = Vec::new();
    for _ in 0..n {
        let started = Instant::now();
        let r = s.call("peek", json!({}));
        warm.push(started.elapsed());
        inside.push(Duration::from_secs_f64(
            r["wall_ms"].as_f64().unwrap() / 1000.0,
        ));
    }
    let med = |v: &mut Vec<Duration>| {
        v.sort();
        v[v.len() / 2]
    };
    println!(
        "cold run (spawn + load + call): median {:?}\nwarm serve spawn + load: {:?}\nwarm call, round trip: median {:?}\nwarm call, inside the supervisor: median {:?}",
        med(&mut cold),
        spawn,
        med(&mut warm),
        med(&mut inside)
    );
}
