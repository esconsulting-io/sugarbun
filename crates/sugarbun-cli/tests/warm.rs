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

export const peek = () => ({ calls, leaked: globalThis.leaked ?? null, timers: typeof globalThis.pendingTimer });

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

export const env = function (name: string) {
  return sugarbun.env.get(name);
};

export function big(n: number) {
  return "x".repeat(n);
}

export function hog() {
  const keep = [];
  for (;;) keep.push(new Array(1 << 20).fill(7));
}

export async function ask(question: string) {
  const answer = await sugarbun.hostCall("ask", { question });
  return { answer };
}

export async function ask_twice() {
  const [a, b] = await Promise.all([sugarbun.hostCall("one"), sugarbun.hostCall("two", 2)]);
  return [a, b];
}

export async function ask_and_catch() {
  try {
    await sugarbun.hostCall("refused");
    return "resolved";
  } catch (e) {
    return "rejected: " + e.message;
  }
}

export async function probe(host: string) {
  try { await fetch(`https://${host}/`); return "fetched"; } catch (e) { return String(e.message); }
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
        Self::start_with(dir, flags, true)
    }

    fn start_with(dir: &std::path::Path, flags: &[&str], cgroup: bool) -> Serve {
        require_cgroup();
        let mut cmd = Command::new(BIN);
        if !cgroup {
            cmd.env_remove("SUGARBUN_CGROUP");
        }
        let mut child = cmd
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
        let expected = if cgroup && cfg!(target_os = "linux") {
            "cgroup"
        } else {
            "watchdog"
        };
        assert_eq!(ready["memory_limit"], expected, "{first}");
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

    fn write(&mut self, req: Value) {
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{req}").unwrap();
        stdin.flush().unwrap();
    }

    fn read(&mut self) -> Value {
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
fn load_time_grants_apply_and_calls_can_replace_them() {
    let t = kit();
    let mut s = Serve::start(&t.path(), &[]);
    let r = s.send(json!({"op": "load", "path": "kit.sugar", "allow_net": ["a.sugarbun-test.example"], "allow_env": ["SUGARBUN_TEST_TOKEN"]}));
    assert_eq!(r["ok"], true, "{r}");
    let granted = |v: &Value| !v.as_str().unwrap().contains("is not a granted host");
    let v = s.value("probe", json!({"host": "a.sugarbun-test.example"}));
    assert!(granted(&v), "{v}");
    assert_eq!(
        s.value("env", json!({"name": "SUGARBUN_TEST_TOKEN"})),
        "tok"
    );
    // An empty list replaces the load-time grant: no network for this call.
    let r = s.send(json!({"op": "call", "export": "probe", "args": {"host": "a.sugarbun-test.example"}, "allow_net": []}));
    assert!(!granted(&r["value"]), "{r}");
    // A missing key keeps it; other keys are untouched.
    let r = s.send(json!({"op": "call", "export": "env", "args": {"name": "SUGARBUN_TEST_TOKEN"}, "allow_net": []}));
    assert_eq!(r["value"], "tok", "{r}");
    let r = s.send(json!({"op": "call", "export": "probe", "args": {"host": "b.sugarbun-test.example"}, "allow_net": ["b.sugarbun-test.example"]}));
    assert!(granted(&r["value"]), "{r}");
    // Loading the same bundle again replaces the load-time grants.
    s.send(json!({"op": "load", "path": "kit.sugar"}));
    let v = s.value("probe", json!({"host": "a.sugarbun-test.example"}));
    assert!(!granted(&v), "{v}");
}

#[test]
fn host_calls_round_trip_through_the_caller() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    s.write(json!({"op": "call", "export": "ask", "args": {"question": "why"}, "timeout_s": 10}));
    let hc = s.read();
    assert_eq!(hc["host_call"]["name"], "ask", "{hc}");
    assert_eq!(hc["host_call"]["payload"], json!({"question": "why"}));
    s.write(json!({"op": "host_result", "id": hc["host_call"]["id"], "ok": true, "value": {"because": 42}}));
    let r = s.read();
    assert_eq!(r["value"], json!({"answer": {"because": 42}}), "{r}");

    s.write(json!({"op": "call", "export": "ask_twice", "args": {}}));
    let (a, b) = (s.read(), s.read());
    // Answer out of order.
    s.write(json!({"op": "host_result", "id": b["host_call"]["id"], "ok": true, "value": "B"}));
    s.write(json!({"op": "host_result", "id": a["host_call"]["id"], "ok": true, "value": "A"}));
    let names = (
        a["host_call"]["name"].clone(),
        b["host_call"]["name"].clone(),
    );
    assert_eq!(names, (json!("one"), json!("two")));
    assert_eq!(b["host_call"]["payload"], 2);
    assert_eq!(s.read()["value"], json!(["A", "B"]));

    s.write(json!({"op": "call", "export": "ask_and_catch", "args": {}}));
    let hc = s.read();
    s.write(json!({"op": "host_result", "id": hc["host_call"]["id"], "ok": false, "error": "not allowed here"}));
    assert_eq!(s.read()["value"], "rejected: not allowed here");
    assert!(running(s.worker_pid));
}

#[test]
fn a_host_that_never_answers_hits_the_call_timeout() {
    let t = kit();
    let mut s = loaded(&t, &[]);
    let pid = s.worker_pid;
    let started = Instant::now();
    s.write(json!({"op": "call", "export": "ask", "args": {"question": "?"}, "timeout_s": 0.5}));
    let hc = s.read();
    assert!(hc.get("host_call").is_some(), "{hc}");
    let r = s.read();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(
        (r["exit_code"].as_i64(), r["alive"].as_bool()),
        (Some(4), Some(false)),
        "{r}"
    );
    assert!(gone_within(pid, Duration::from_secs(2)));
    // serve exits once the worker is gone, so a late answer either reaches
    // a serve that drops it or meets a closed pipe. Neither may break serve.
    let late = json!({"op": "host_result", "id": hc["host_call"]["id"], "ok": true, "value": 1});
    let stdin = s.stdin.as_mut().unwrap();
    let _ = writeln!(stdin, "{late}").and_then(|_| stdin.flush());
    assert_eq!(s.child.wait().unwrap().code(), Some(0));
}

#[test]
fn host_calls_without_a_handler_fail_in_one_shot_runs() {
    let t = kit();
    let r = t.run(&[
        "run",
        "kit.sugar",
        "--export",
        "ask_and_catch",
        "--args",
        "{}",
    ]);
    assert_eq!(
        r.json(),
        json!("rejected: host calls are only answered on a warm worker with a host handler")
    );
}

#[test]
fn without_a_cgroup_the_watchdog_caps_memory() {
    let t = kit();
    let mut s = Serve::start_with(&t.path(), &["--memory-mb=64"], false);
    assert_eq!(
        s.send(json!({"op": "load", "path": "kit.sugar"}))["ok"],
        true
    );
    assert_eq!(s.value("bump", json!({})), json!({"calls": 1, "leaked": 1}));
    let pid = s.worker_pid;
    let r = s.send(json!({"op": "call", "export": "hog", "args": {}, "timeout_s": 20}));
    assert_eq!(
        (r["exit_code"].as_i64(), r["alive"].as_bool()),
        (Some(4), Some(false)),
        "{r}"
    );
    assert!(r["error"].as_str().unwrap().contains("memory"), "{r}");
    assert!(gone_within(pid, Duration::from_secs(2)));
}

#[test]
fn private_hosts_are_reachable_only_when_the_caller_allows_them() {
    let srv = tls_server();
    let t = kit();
    let mut s = Serve::start(&t.path(), &[]);
    let host = format!("localhost:{}", srv.port);
    let ca = srv.ca_file.to_str().unwrap();
    let r =
        s.send(json!({"op": "load", "path": "kit.sugar", "allow_net": [host], "ca_certs": [ca]}));
    assert_eq!(r["ok"], true, "{r}");
    let v = s.value("probe", json!({"host": host}));
    assert!(v.as_str().unwrap().contains("loopback"), "{v}");
    let r = s.send(
        json!({"op": "call", "export": "probe", "args": {"host": host}, "allow_private_net": true}),
    );
    assert_eq!(r["value"], "fetched", "{r}");
}

#[test]
fn private_access_is_granted_per_host_not_per_call() {
    let srv = tls_server();
    let t = kit();
    let mut s = Serve::start(&t.path(), &[]);
    let host = format!("localhost:{}", srv.port);
    let ca = srv.ca_file.to_str().unwrap();
    let r =
        s.send(json!({"op": "load", "path": "kit.sugar", "allow_net": [host], "ca_certs": [ca]}));
    assert_eq!(r["ok"], true, "{r}");
    // Another listed name does not open this one.
    let r = s.send(
        json!({"op": "call", "export": "probe", "args": {"host": host},
        "allow_private_hosts": ["printer.local"]}),
    );
    assert!(r["value"].as_str().unwrap().contains("loopback"), "{r}");
    // The listed name, and only it, may resolve to a private address.
    let r = s.send(
        json!({"op": "call", "export": "probe", "args": {"host": host},
        "allow_private_hosts": ["LOCALHOST."]}),
    );
    assert_eq!(r["value"], "fetched", "{r}");
    // An IP literal is not a name.
    let r = s.send(
        json!({"op": "call", "export": "probe", "args": {"host": host},
        "allow_private_hosts": ["127.0.0.1"]}),
    );
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("IP literals"), "{r}");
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

#[test]
fn stateful_worker_keeps_module_state_and_resets_grants_and_timers() {
    let t = kit();
    let mut s = loaded(&t, &["--stateful"]);

    // Module state and globalThis persist across calls.
    assert_eq!(s.value("bump", json!({})), json!({"calls": 1, "leaked": 1}));
    assert_eq!(s.value("bump", json!({})), json!({"calls": 2, "leaked": 2}));
    assert_eq!(
        s.value("peek", json!({})),
        json!({"calls": 2, "leaked": 2, "timers": "undefined"})
    );

    // Per-call grants still apply and revoke between calls.
    let r = s.send(json!({
        "op": "call",
        "export": "env",
        "args": {"name": "SUGARBUN_TEST_TOKEN"},
        "allow_env": ["SUGARBUN_TEST_TOKEN"]
    }));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["value"], json!("tok"));
    let r = s.send(json!({
        "op": "call",
        "export": "env",
        "args": {"name": "SUGARBUN_TEST_TOKEN"}
    }));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["value"], Value::Null, "{r}");

    // Guest errors keep the worker alive and preserve module state.
    let r = s.call("fail", json!({"message": "boom"}));
    assert_eq!(r["ok"], false);
    assert_eq!(r["alive"], true);
    assert!(r["stderr"].as_str().unwrap().contains("before the throw"));
    assert_eq!(s.value("bump", json!({})), json!({"calls": 3, "leaked": 3}));

    // Pending timers from an earlier call do not fire in a later call.
    assert_eq!(s.value("arm", json!({})), json!("armed"));
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(
        s.value("fired", json!({})),
        json!({"fired": false, "microtask": true})
    );

    // Timeouts still kill a stateful worker.
    let pid = s.worker_pid;
    let r = s.send(json!({"op": "call", "export": "spin", "timeout_s": 0.2}));
    assert_eq!(r["ok"], false);
    assert_eq!(r["alive"], false);
    assert!(gone_within(pid, Duration::from_secs(2)));
}

#[test]
fn default_export_bundle_runs_in_stateless_and_stateful_serve() {
    let t = Tool::new();
    t.file(
        "counter.ts",
        r#"
let n = 0;
export default function (arg?: { add?: number }) {
  n += arg?.add ?? 1;
  return { n };
}
"#,
    );
    t.run(&["bundle", "counter.ts", "-o", "counter.sugar"]).ok();

    // Stateless: state resets each call.
    let mut s = Serve::start(&t.path(), &[]);
    let r = s.send(json!({"op": "load", "path": "counter.sugar", "toolkit": false}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["tools"], json!([]));
    let r1 = s.send(json!({"op": "call", "args": {"add": 2}}));
    assert_eq!(r1["ok"], true, "{r1}");
    assert_eq!(r1["value"], json!({"n": 2}));
    let r2 = s.send(json!({"op": "call", "args": {"add": 3}}));
    assert_eq!(r2["ok"], true, "{r2}");
    assert_eq!(r2["value"], json!({"n": 3}));
    // Named export call on a default-export bundle is a usage error.
    let bad = s.send(json!({"op": "call", "export": "default"}));
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["exit_code"], 2);
    assert_eq!(bad["alive"], true);

    // Stateful: state persists across calls (loading from .ts directly).
    let mut s = Serve::start(&t.path(), &["--stateful"]);
    let r = s.send(json!({"op": "load", "path": "counter.ts", "toolkit": false}));
    assert_eq!(r["ok"], true, "{r}");
    let r1 = s.send(json!({"op": "call", "args": {"add": 2}}));
    assert_eq!(r1["value"], json!({"n": 2}));
    let r2 = s.send(json!({"op": "call", "args": {"add": 3}}));
    assert_eq!(r2["value"], json!({"n": 5}));
    let r3 = s.send(json!({"op": "call"}));
    assert_eq!(r3["value"], json!({"n": 6}));

    // --stateful is rejected on `run` and `eval`.
    t.run(&["run", "counter.ts", "--stateful"])
        .fails_with(2, "--stateful applies to serve only");
    t.run(&["eval", "1 + 1", "--stateful"])
        .fails_with(2, "--stateful applies to serve only");
}

#[test]
fn stateful_reset_rejects_dangling_host_calls() {
    let t = Tool::new();
    t.file(
        "dangling.ts",
        r#"
let pending: Promise<unknown> | undefined;

export function start() {
  pending = sugarbun.hostCall("never");
  return "started";
}

export async function check() {
  try {
    await pending;
    return "settled";
  } catch (e: any) {
    return e?.message ?? String(e);
  }
}
"#,
    );
    let mut s = Serve::start(&t.path(), &["--stateful"]);
    let r = s.send(json!({"op": "load", "path": "dangling.ts"}));
    assert_eq!(r["ok"], true, "{r}");

    // Start a fire-and-forget host call and let the first call return without answering it.
    s.write(json!({"op": "call", "export": "start"}));
    let mut done = None;
    for _ in 0..2 {
        let msg = s.read();
        if msg.get("host_call").is_some() {
            continue;
        }
        done = Some(msg);
        break;
    }
    let done = done.expect("start call result");
    assert_eq!(done["ok"], true, "{done}");
    assert_eq!(done["value"], json!("started"));

    // Next call's reset() should reject the stale hostCall promise rather than leaving it hanging.
    let r = s.send(json!({"op": "call", "export": "check", "timeout_s": 2.0}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["value"], json!("the previous call ended"));
}

#[test]
fn read_grants_can_be_replaced_revoked_and_restored_without_replacing_worker() {
    let t = Tool::new();
    t.file("a.txt", "A");
    t.file("b.txt", "B");
    t.file("read.ts", "let n=0; export default (path) => { n++; try { return [n,sugarbun.readText(path)]; } catch(e) { return [n,e.name]; } }");
    for stateful in [false, true] {
        let flags: &[&str] = if stateful { &["--stateful"] } else { &[] };
        let mut s = Serve::start(&t.path(), flags);
        let r = s.send(json!({"op":"load", "path":"read.ts", "toolkit":false, "allow_read":[t.path().join("a.txt")]}));
        assert_eq!(r["ok"], true, "{r}");
        for (index, (path, grant, expected)) in [
            ("a.txt", json!([t.path().join("a.txt")]), "A"),
            ("a.txt", json!([]), "PermissionDenied"),
            ("b.txt", json!([t.path().join("b.txt")]), "B"),
            ("a.txt", json!([t.path().join("a.txt")]), "A"),
        ]
        .into_iter()
        .enumerate()
        {
            let r = s.send(json!({"op":"call", "args":path, "allow_read":grant}));
            assert_eq!(r["ok"], true, "{r}");
            assert_eq!(
                r["value"],
                json!([if stateful { index + 1 } else { 1 }, expected]),
                "{r}"
            );
        }
    }
}

#[test]
fn write_grants_can_be_replaced_and_revoked_per_call() {
    let t = Tool::new();
    std::fs::create_dir_all(t.path().join("a")).unwrap();
    std::fs::create_dir_all(t.path().join("b")).unwrap();
    t.file(
        "write.ts",
        "export default (path) => { try { sugarbun.writeText(path, 'x', {mode:'overwrite'}); return 'ok'; } catch(e) { return e.name; } }",
    );
    let mut s = Serve::start(&t.path(), &[]);
    let r = s.send(json!({"op":"load", "path":"write.ts", "toolkit":false, "allow_write":[t.path().join("a")]}));
    assert_eq!(r["ok"], true, "{r}");
    for (path, grant, expected) in [
        ("a/f", None, "ok"),
        ("a/f", Some(json!([])), "PermissionDenied"),
        ("b/f", Some(json!([t.path().join("b")])), "ok"),
        ("b/f", None, "PermissionDenied"),
    ] {
        let mut req = json!({"op":"call", "args":path});
        if let Some(g) = grant {
            req["allow_write"] = g;
        }
        let r = s.send(req);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["value"], json!(expected), "{path}: {r}");
    }
    let r = s.send(json!({"op":"call", "args":"a/f", "allow_write":["/tmp"]}));
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("too broad"), "{r}");
}
