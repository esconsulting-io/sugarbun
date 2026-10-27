//! H1 from the PR #2 security review: fetch-and-abort churn used to free
//! each slot at the abort while the parent's thread lived on, so the
//! supervisor grew to ~2000 threads (against a cap of 8). A slot is now held
//! until its thread exits, and connect, TLS, and DNS have hard timeouts.

mod common;
use common::*;

/// The review's PoC, verbatim apart from the port.
#[cfg(target_os = "linux")]
fn churn_tool(port: u16, rounds: usize) -> String {
    format!(
        r#"export default async function () {{
  const sleep = (ms: number) => new Promise(r => setTimeout(r, ms));
  let refused = 0;
  for (let round = 0; round < {rounds}; round++) {{
    const cs: AbortController[] = [];
    for (let i = 0; i < 8; i++) {{
      const c = new AbortController();
      fetch("https://127.0.0.1:{port}/", {{ signal: c.signal }}).catch((e) => {{ if (String(e.message).includes("at most")) refused++; }});
      cs.push(c);
    }}
    await sleep(15);
    cs.forEach(c => c.abort());
  }}
  await sleep(500);
  return {{ done: true, refused }};
}}"#
    )
}

#[test]
#[cfg(target_os = "linux")]
fn review_poc_fetch_abort_churn_keeps_parent_threads_bounded() {
    let (port, _held) = tarpit();
    let t = Tool::new();
    t.file("churn.ts", &churn_tool(port, 250));
    require_cgroup();
    let grant = format!("--allow-net=127.0.0.1:{port}");
    let mut cli = std::process::Command::new(BIN)
        .args([
            "run",
            "churn.ts",
            &grant,
            "--allow-private-net",
            "--timeout-s=20",
        ])
        .current_dir(t.dir.path())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let pid = cli.id();
    let mut max = 0;
    let mut samples = Vec::new();
    while cli.try_wait().unwrap().is_none() {
        let n = thread_count(pid);
        max = max.max(n);
        samples.push(n);
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let out = cli.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "stdout {stdout}\nstderr {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout.contains("\"done\":true"), "{stdout}");
    // Main, stdout reader, waiter, fetch server, and at most 8 request
    // threads. Before the fix this climbed past 2000 (one per aborted fetch).
    // (about 9 at rest: main, signals, waiter, readers, the fetch server.)
    assert!(
        max <= 9 + 8 + 3,
        "supervisor threads peaked at {max}: {samples:?}"
    );
}

#[test]
fn a_stalled_handshake_ends_at_the_connect_timeout_not_the_deadline() {
    let (port, _held) = tarpit();
    let t = Tool::new();
    t.file(
        "stall.ts",
        &format!(
            "export default async () => {{ const t = Date.now(); try {{ await fetch('https://127.0.0.1:{port}/'); return 'connected?'; }} catch (e) {{ return {{ ms: Date.now() - t, msg: String(e.message) }}; }} }}"
        ),
    );
    let grant = format!("--allow-net=127.0.0.1:{port}");
    let v = t
        .run(&[
            "run",
            "stall.ts",
            &grant,
            "--allow-private-net",
            "--timeout-s=30",
        ])
        .json();
    let ms = v["ms"].as_f64().unwrap_or(f64::MAX);
    assert!(
        (4000.0..15000.0).contains(&ms),
        "the handshake stall should end near 5 s, not the 30 s deadline: {v}"
    );
    assert!(
        v["msg"].as_str().unwrap().contains("timeout")
            || v["msg"].as_str().unwrap().contains("timed out"),
        "{v}"
    );
}

#[test]
fn per_run_fetch_cap() {
    // 1024 fetches per run, in total; then refusals, not more threads.
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "many.ts",
        r#"export default async (a: { base: string }) => {
  let ok = 0, capped = 0;
  for (let i = 0; i < 1030; i++) {
    try { await (await fetch(a.base + "/json")).text(); ok++; }
    catch (e) { if (String(e.message).includes("per run")) capped++; else throw e; }
  }
  return { ok, capped };
}"#,
    );
    let args = serde_json::json!({ "base": srv.url("") }).to_string();
    let lab = srv.lab();
    let mut argv: Vec<&str> = vec!["run", "many.ts", "--args", &args, "--timeout-s=120"];
    argv.extend(lab.iter().map(String::as_str));
    let v = t.run(&argv).json();
    assert_eq!(v, serde_json::json!({ "ok": 1024, "capped": 6 }));
}
