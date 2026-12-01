//! `fetch` goes through the parent. These are the parent's refusals, the
//! paths that are allowed, and aborts, against a local HTTPS server.

mod common;
use common::*;

const FETCH_TOOL: &str = r#"export default async function (a: { url: string, method?: string, body?: string, repeat?: number, headers?: any }) {
  try {
    const body = a.repeat ? "x".repeat(a.repeat) : a.body;
    const r = await fetch(a.url, { method: a.method, body, headers: a.headers });
    const text = await r.text();
    return { status: r.status, ok: r.ok, redirected: r.redirected, url: r.url, body: text };
  } catch (e) {
    return { error: e.name + ": " + e.message };
  }
}"#;

fn tool() -> Tool {
    let t = Tool::new();
    t.file("fetch.ts", FETCH_TOOL);
    t
}

fn call(t: &Tool, args: serde_json::Value, flags: &[String]) -> serde_json::Value {
    let a = args.to_string();
    let mut argv: Vec<&str> = vec!["run", "fetch.ts", "--args", &a];
    argv.extend(flags.iter().map(String::as_str));
    t.run(&argv).json()
}

fn denied(v: &serde_json::Value, needle: &str) {
    let e = v["error"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a fetch error, got {v}"));
    assert!(e.starts_with("TypeError: fetch failed:"), "{e}");
    assert!(e.contains(needle), "{e} should mention {needle}");
}

fn flags(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn no_grant_no_network() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/json") }),
        &[srv.ca_flag()],
    );
    denied(&v, "is not a granted host");
}

#[test]
fn other_host_denied() {
    let t = tool();
    let v = call(
        &t,
        serde_json::json!({ "url": "https://other.example.com/" }),
        &flags(&["--allow-net=api.example.com"]),
    );
    denied(&v, "other.example.com:443 is not a granted host");
}

#[test]
fn bare_host_means_port_443() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/json") }),
        &flags(&[
            "--allow-net=localhost",
            "--allow-private-net",
            &srv.ca_flag(),
        ]),
    );
    denied(&v, &format!("localhost:{} is not a granted host", srv.port));
}

#[test]
fn https_only() {
    let (t, srv) = (tool(), tls_server());
    let http = srv.url("/json").replace("https", "http");
    denied(
        &call(&t, serde_json::json!({ "url": http }), &srv.lab()),
        "only https",
    );
}

#[test]
fn ip_literals_must_be_listed_exactly_and_stay_private_without_the_lab_flag() {
    let (t, srv) = (tool(), tls_server());
    let ip = format!("https://127.0.0.1:{}/json", srv.port);
    // Granting the name does not grant the address.
    denied(
        &call(&t, serde_json::json!({ "url": ip }), &srv.lab()),
        "is not a granted host",
    );
    // Listed exactly, but loopback: still refused without the lab flag.
    let grant = format!("--allow-net=127.0.0.1:{}", srv.port);
    let v = call(
        &t,
        serde_json::json!({ "url": ip }),
        &[grant.clone(), srv.ca_flag()],
    );
    denied(&v, "loopback, private, link-local, or metadata");
    // With the lab flag the connection is made. The certificate is for
    // `localhost`, so TLS then refuses the IP, which proves the parent
    // connected rather than refusing the URL.
    let v = call(
        &t,
        serde_json::json!({ "url": ip }),
        &[grant, "--allow-private-net".into(), srv.ca_flag()],
    );
    denied(&v, "certificate");
}

#[test]
fn loopback_blocked_without_the_lab_flag() {
    let (t, srv) = (tool(), tls_server());
    let grant = format!("--allow-net=localhost:{}", srv.port);
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/json") }),
        &[grant, srv.ca_flag()],
    );
    denied(&v, "loopback, private, link-local, or metadata");
}

#[test]
fn ca_cert_is_needed_for_a_private_ca_and_must_be_a_pem() {
    let (t, srv) = (tool(), tls_server());
    let grant = format!("--allow-net=localhost:{}", srv.port);
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/json") }),
        &[grant.clone(), "--allow-private-net".into()],
    );
    denied(&v, "UnknownIssuer");
    t.file("not-a-cert.pem", "hello");
    let args = serde_json::json!({ "url": srv.url("/json") }).to_string();
    t.run(&[
        "run",
        "fetch.ts",
        "--args",
        &args,
        &grant,
        "--ca-cert=not-a-cert.pem",
    ])
    .fails_with(2, "no PEM certificates");
    t.run(&[
        "run",
        "fetch.ts",
        "--args",
        &args,
        &grant,
        "--ca-cert=missing.pem",
    ])
    .fails_with(2, "missing.pem");
}

#[test]
fn granted_request_round_trips() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/json") }),
        &srv.lab(),
    );
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(v["body"], r#"{"items":[1,2,3],"ok":true}"#);
    assert_eq!(v["redirected"], false);
}

#[test]
fn post_body_and_headers_reach_the_server_but_host_is_the_parents() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/echo"), "method": "POST", "body": "hi there",
            "headers": { "x-test": "1", "host": "evil.example", "authorization": "Bearer t" } }),
        &srv.lab(),
    );
    let echo: serde_json::Value = serde_json::from_str(v["body"].as_str().unwrap()).unwrap();
    assert_eq!(echo["method"], "POST");
    assert_eq!(echo["body"], "hi there");
    assert_eq!(echo["headers"]["x-test"], "1");
    assert_eq!(echo["headers"]["authorization"], "Bearer t");
    assert_eq!(echo["headers"]["host"], format!("localhost:{}", srv.port));
}

#[test]
fn redirects_are_rechecked() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/redirect?to=/json") }),
        &srv.lab(),
    );
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(v["redirected"], true);
    assert_eq!(v["url"], srv.url("/json"));
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/redirect?to=https://other.example.com/") }),
        &srv.lab(),
    );
    denied(&v, "redirect to https://other.example.com/ denied");
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/redirect?to=https://localhost/json") }),
        &srv.lab(),
    );
    denied(&v, "localhost:443 is not a granted host");
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/redirect?to=http://localhost:PORT/json") }),
        &srv.lab(),
    );
    denied(&v, "only https");
    denied(
        &call(
            &t,
            serde_json::json!({ "url": srv.url("/loop") }),
            &srv.lab(),
        ),
        "more than 5 redirects",
    );
}

#[test]
fn response_body_cap() {
    let (t, srv) = (tool(), tls_server());
    denied(
        &call(
            &t,
            serde_json::json!({ "url": srv.url("/big") }),
            &srv.lab(),
        ),
        "1048576-byte cap",
    );
}

#[test]
fn request_body_cap_and_methods() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/echo"), "method": "POST", "repeat": 1024 * 1024 + 1 }),
        &srv.lab(),
    );
    assert!(
        v["error"].as_str().unwrap().contains("the cap is 1048576"),
        "{v}"
    );
    let v = call(
        &t,
        serde_json::json!({ "url": srv.url("/json"), "method": "POST", "repeat": 1024 * 1024 }),
        &srv.lab(),
    );
    assert_eq!(v["status"], 200, "a body of exactly 1 MiB is allowed");
    for m in ["OPTIONS", "TRACE", "CONNECT"] {
        denied(
            &call(
                &t,
                serde_json::json!({ "url": srv.url("/json"), "method": m }),
                &srv.lab(),
            ),
            "not allowed",
        );
    }
    for m in ["PUT", "PATCH", "DELETE"] {
        let v = call(
            &t,
            serde_json::json!({ "url": srv.url("/echo"), "method": m }),
            &srv.lab(),
        );
        assert_eq!(v["status"], 200, "{m}: {v}");
    }
}

fn run_tool(t: &Tool, file: &str, srv: &TlsServer, extra: &[&str]) -> Run {
    let args = serde_json::json!({ "base": srv.url("") }).to_string();
    let lab = srv.lab();
    let mut argv: Vec<&str> = vec!["run", file, "--args", &args];
    argv.extend(lab.iter().map(String::as_str));
    argv.extend_from_slice(extra);
    t.run(&argv)
}

#[test]
fn in_flight_cap_is_eight() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "many.ts",
        r#"export default async function (a: { base: string }) {
  const results = await Promise.allSettled(Array.from({ length: 9 }, () => fetch(a.base + "/slow?ms=300").then(r => r.status)));
  return results.map(r => r.status === "fulfilled" ? r.value : String(r.reason.message));
}"#,
    );
    let v = run_tool(&t, "many.ts", &srv, &[]).json();
    let arr = v.as_array().unwrap();
    assert_eq!(arr.iter().filter(|x| **x == 200).count(), 8, "{v}");
    assert!(
        arr[8].as_str().unwrap().contains("at most 8 fetch calls"),
        "{v}"
    );
}

#[test]
fn deadline_kills_a_slow_fetch() {
    let (t, srv) = (tool(), tls_server());
    let args = serde_json::json!({ "url": srv.url("/slow?ms=10000") }).to_string();
    let lab = srv.lab();
    let mut argv: Vec<&str> = vec!["run", "fetch.ts", "--args", &args, "--timeout-s=1"];
    argv.extend(lab.iter().map(String::as_str));
    let r = t.run(&argv);
    r.fails_with(4, "wall-clock limit");
    assert!(r.elapsed.as_secs_f64() < 3.0, "took {:?}", r.elapsed);
}

#[test]
fn abort_cancels_the_request_in_the_parent() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "abort.ts",
        r#"export default async function (a: { base: string }) {
  const c = new AbortController();
  const started = Date.now();
  const p = fetch(a.base + "/trickle", { signal: c.signal });
  setTimeout(() => c.abort(), 300);
  let name = "", isDom = false;
  try { await p; } catch (e) { name = e.name; isDom = e instanceof DOMException; }
  const abortedAfter = Date.now() - started;
  // Give the server a moment to notice the closed connection, then ask it.
  await new Promise(r => setTimeout(r, 500));
  const stats = await (await fetch(a.base + "/stats")).json();
  return { name, isDom, abortedAfter, broken: stats.broken };
}"#,
    );
    let r = run_tool(&t, "abort.ts", &srv, &[]);
    let v = r.json();
    assert_eq!(v["name"], "AbortError", "{v}");
    assert_eq!(v["isDom"], true);
    assert!(v["abortedAfter"].as_f64().unwrap() < 2000.0, "{v}");
    assert!(
        v["broken"].as_u64().unwrap() >= 1,
        "the parent kept the connection open: {v}"
    );
    assert!(r.elapsed.as_secs_f64() < 10.0, "took {:?}", r.elapsed);
}

#[test]
fn abort_reasons_and_already_aborted_signals() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "reasons.ts",
        r#"export default async function (a: { base: string }) {
  const out: Record<string, string> = {};
  const name = async (k: string, p: Promise<unknown>) => { try { await p; out[k] = "resolved"; } catch (e) { out[k] = e && e.name ? e.name : String(e); } };
  await name("already", fetch(a.base + "/json", { signal: AbortSignal.abort() }));
  await name("custom", (() => { const c = new AbortController(); const p = fetch(a.base + "/slow?ms=3000", { signal: c.signal }); c.abort("my reason"); return p; })());
  await name("timeout", fetch(a.base + "/slow?ms=3000", { signal: AbortSignal.timeout(100) }));
  await name("notAborted", fetch(a.base + "/json", { signal: new AbortController().signal }).then(r => r.text()));
  await name("request", fetch(new Request(a.base + "/slow?ms=3000", { signal: AbortSignal.timeout(50) })));
  return out;
}"#,
    );
    let v = run_tool(&t, "reasons.ts", &srv, &[]).json();
    assert_eq!(
        v,
        serde_json::json!({ "already": "AbortError", "custom": "my reason", "timeout": "TimeoutError", "notAborted": "resolved", "request": "TimeoutError" })
    );
}

#[test]
fn response_api() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "resp.ts",
        r#"export default async function (a: { base: string }) {
  const r = await fetch(new URL(a.base + "/json"));
  const c = r.clone();
  const j = await r.json();
  let reused = "";
  try { await r.text(); } catch (e) { reused = e.name; }
  const buf = new Uint8Array(await c.arrayBuffer());
  return { j, reused, len: buf.length, ct: r.headers.get("Content-Type"), has: r.headers.has("content-length"), type: r.type };
}"#,
    );
    let v = run_tool(&t, "resp.ts", &srv, &[]).json();
    assert_eq!(v["j"]["items"][2], 3);
    assert_eq!(v["reused"], "TypeError");
    assert_eq!(v["len"], 27);
    assert_eq!(v["ct"], "application/json");
    assert_eq!(v["has"], true);
    assert_eq!(v["type"], "basic");
}

#[test]
fn max_body_mb_raises_the_cap_both_ways() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "big.ts",
        r#"export default async function (a: { base: string }) {
  const out: Record<string, unknown> = {};
  try { out.down = (await (await fetch(a.base + "/big")).arrayBuffer()).byteLength; } catch (e) { out.down = e.message; }
  try {
    const r = await fetch(a.base + "/echo", { method: "POST", body: "x".repeat(1024 * 1024 + 1) });
    out.up = (await r.json()).body.length;
  } catch (e) { out.up = e.message; }
  return out;
}"#,
    );
    let v = run_tool(&t, "big.ts", &srv, &[]).json();
    assert!(
        v["down"].as_str().unwrap().contains("1048576-byte cap"),
        "{v}"
    );
    assert!(
        v["up"].as_str().unwrap().contains("the cap is 1048576"),
        "{v}"
    );
    let v = run_tool(&t, "big.ts", &srv, &["--max-body-mb=3"]).json();
    assert_eq!(v["down"], 2 * 1024 * 1024, "{v}");
    assert_eq!(v["up"], 1024 * 1024 + 1, "{v}");
    let v = run_tool(&t, "big.ts", &srv, &["--max-body-mb", "2"]).json();
    assert!(
        v["down"].as_str().unwrap().contains("2097152-byte cap"),
        "{v}"
    );
    for bad in [
        "--max-body-mb=0",
        "--max-body-mb=1025",
        "--max-body-mb=1.5",
        "--max-body-mb=x",
    ] {
        run_tool(&t, "big.ts", &srv, &[bad]).fails_with(2, "--max-body-mb must be");
    }
}

#[test]
fn response_body_is_a_stream_and_stream_bodies_are_sent() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "streams.ts",
        r#"export default async function (a: { base: string }) {
  const r = await fetch(a.base + "/json");
  const body = r.body!;
  const before = r.bodyUsed;
  const chunks: number[] = [];
  for await (const c of body) chunks.push(c.length);
  let again = "";
  try { await r.text(); } catch (e) { again = e.name; }

  const enc = new TextEncoder();
  const parts = ["he", "llo ", "stream"];
  const upload = new ReadableStream({
    pull(c) { const p = parts.shift(); if (p === undefined) c.close(); else c.enqueue(enc.encode(p)); },
  });
  const echoed = await (await fetch(a.base + "/echo", { method: "POST", body: upload, duplex: "half" } as any)).json();

  const huge = new ReadableStream({ pull(c) { c.enqueue(new Uint8Array(512 * 1024)); } });
  let capped = "";
  try { await fetch(a.base + "/echo", { method: "POST", body: huge }); } catch (e) { capped = e.message; }

  const piped = await (await fetch(a.base + "/json")).body!
    .pipeThrough(new TextDecoderStream())
    .getReader().read();
  return { before, after: r.bodyUsed, chunks, again, echoed: echoed.body, capped, piped: JSON.parse(piped.value!).ok };
}"#,
    );
    let v = run_tool(&t, "streams.ts", &srv, &[]).json();
    assert_eq!(v["before"], false, "{v}");
    assert_eq!(v["after"], true, "{v}");
    assert_eq!(
        v["chunks"],
        serde_json::json!([27]),
        "one buffered chunk: {v}"
    );
    assert_eq!(v["again"], "TypeError");
    assert_eq!(v["echoed"], "hello stream");
    assert!(
        v["capped"]
            .as_str()
            .unwrap()
            .contains("over the 1048576-byte cap"),
        "{v}"
    );
    assert_eq!(v["piped"], true);
}

#[test]
fn form_data_and_blob_bodies() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "form.ts",
        r#"export default async function (a: { base: string }) {
  const fd = new FormData();
  fd.append("model", "whisper-1");
  fd.append("file", new Blob([new Uint8Array([1, 2, 3])], { type: "audio/wav" }), "a.wav");
  const r = await (await fetch(a.base + "/echo", { method: "POST", body: fd })).json();
  const b = await (await fetch(a.base + "/echo", { method: "POST", body: new Blob(['{"k":1}'], { type: "application/json" }) })).json();
  return { ct: r.headers["content-type"], body: r.body, blobCt: b.headers["content-type"], blobBody: b.body };
}"#,
    );
    let v = run_tool(&t, "form.ts", &srv, &[]).json();
    let ct = v["ct"].as_str().unwrap();
    let boundary = ct.strip_prefix("multipart/form-data; boundary=").expect(ct);
    let body = v["body"].as_str().unwrap();
    assert!(
        body.starts_with(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n"
        )),
        "{body:?}"
    );
    assert!(body.contains("Content-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\n\u{1}\u{2}\u{3}\r\n"), "{body:?}");
    assert!(body.ends_with(&format!("--{boundary}--\r\n")), "{body:?}");
    assert_eq!(v["blobCt"], "application/json");
    assert_eq!(v["blobBody"], r#"{"k":1}"#);
}

#[test]
fn redirects_strip_credentials_on_port_change_but_keep_same_origin() {
    let (t, first, second) = (tool(), tls_server(), tls_server());
    let mut flags = first.lab();
    flags.push(format!("--allow-net=localhost:{}", second.port));
    flags.push(second.ca_flag());
    for (target, keep) in [(first.url("/echo"), true), (second.url("/echo"), false)] {
        let v = call(
            &t,
            serde_json::json!({
                "url": first.url(&format!("/redirect?to={target}")),
                "headers": {"Authorization": "Bearer secret", "Cookie": "session=secret", "x-test": "kept"}
            }),
            &flags,
        );
        let echo: serde_json::Value = serde_json::from_str(v["body"].as_str().unwrap()).unwrap();
        assert_eq!(echo["headers"]["x-test"], "kept");
        assert_eq!(echo["headers"]["authorization"].is_string(), keep);
        assert_eq!(echo["headers"]["cookie"].is_string(), keep);
    }
}
