//! `fetch` goes through the parent. These are the parent's refusals and the
//! one path that is allowed, against a local HTTPS server.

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

fn call(t: &Tool, srv: &TlsServer, args: serde_json::Value, flags: &[&str]) -> serde_json::Value {
    let a = args.to_string();
    let mut argv = vec!["run", "fetch.ts", "--args", &a];
    argv.extend_from_slice(flags);
    t.run_env(&argv, &[("SSL_CERT_FILE", srv.ca_file.to_str().unwrap())])
        .json()
}

fn denied(v: &serde_json::Value, needle: &str) {
    let e = v["error"]
        .as_str()
        .unwrap_or_else(|| panic!("expected a fetch error, got {v}"));
    assert!(e.starts_with("TypeError: fetch failed:"), "{e}");
    assert!(e.contains(needle), "{e} should mention {needle}");
}

const LAB: &[&str] = &["--allow-net=localhost", "--allow-private-net"];

#[test]
fn no_grant_no_network() {
    let (t, srv) = (tool(), tls_server());
    denied(
        &call(
            &t,
            &srv,
            serde_json::json!({ "url": srv.url("/json") }),
            &[],
        ),
        "not in --allow-net",
    );
}

#[test]
fn other_host_denied() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": "https://other.example.com/" }),
        &["--allow-net=api.example.com"],
    );
    denied(&v, "\"other.example.com\" is not in --allow-net");
}

#[test]
fn https_only_and_no_ip_literals() {
    let (t, srv) = (tool(), tls_server());
    let http = srv.url("/json").replace("https", "http");
    denied(
        &call(&t, &srv, serde_json::json!({ "url": http }), LAB),
        "only https",
    );
    let ip = format!("https://127.0.0.1:{}/json", srv.port);
    denied(
        &call(&t, &srv, serde_json::json!({ "url": ip }), LAB),
        "IP-literal",
    );
    denied(
        &call(
            &t,
            &srv,
            serde_json::json!({ "url": "https://[::1]/" }),
            LAB,
        ),
        "IP-literal",
    );
}

#[test]
fn loopback_blocked_without_the_lab_flag() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": srv.url("/json") }),
        &["--allow-net=localhost"],
    );
    denied(&v, "loopback, private, link-local, or metadata");
}

#[test]
fn granted_request_round_trips() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": srv.url("/json") }),
        LAB,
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
        &srv,
        serde_json::json!({ "url": srv.url("/echo"), "method": "POST", "body": "hi there",
            "headers": { "x-test": "1", "host": "evil.example", "authorization": "Bearer t" } }),
        LAB,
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
        &srv,
        serde_json::json!({ "url": srv.url("/redirect?to=/json") }),
        LAB,
    );
    assert_eq!(v["status"], 200, "{v}");
    assert_eq!(v["redirected"], true);
    assert_eq!(v["url"], srv.url("/json"));
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": srv.url("/redirect?to=https://other.example.com/") }),
        LAB,
    );
    denied(&v, "redirect to https://other.example.com/ denied");
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": srv.url("/redirect?to=http://localhost:PORT/json") }),
        LAB,
    );
    denied(&v, "only https");
    denied(
        &call(
            &t,
            &srv,
            serde_json::json!({ "url": srv.url("/loop") }),
            LAB,
        ),
        "more than 5 redirects",
    );
}

#[test]
fn response_body_cap() {
    let (t, srv) = (tool(), tls_server());
    denied(
        &call(&t, &srv, serde_json::json!({ "url": srv.url("/big") }), LAB),
        "1048576-byte cap",
    );
}

#[test]
fn request_body_cap_and_methods() {
    let (t, srv) = (tool(), tls_server());
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": srv.url("/echo"), "method": "POST", "repeat": 1024 * 1024 + 1 }),
        LAB,
    );
    assert!(
        v["error"].as_str().unwrap().contains("the cap is 1048576"),
        "{v}"
    );
    let v = call(
        &t,
        &srv,
        serde_json::json!({ "url": srv.url("/json"), "method": "POST", "repeat": 1024 * 1024 }),
        LAB,
    );
    assert_eq!(v["status"], 200, "a body of exactly 1 MiB is allowed");
    for m in ["OPTIONS", "TRACE", "CONNECT"] {
        denied(
            &call(
                &t,
                &srv,
                serde_json::json!({ "url": srv.url("/json"), "method": m }),
                LAB,
            ),
            "not allowed",
        );
    }
    for m in ["PUT", "PATCH", "DELETE"] {
        let v = call(
            &t,
            &srv,
            serde_json::json!({ "url": srv.url("/echo"), "method": m }),
            LAB,
        );
        assert_eq!(v["status"], 200, "{m}: {v}");
    }
}

#[test]
fn in_flight_cap_is_eight() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "many.ts",
        r#"export default async function (a: { url: string }) {
  const results = await Promise.allSettled(Array.from({ length: 9 }, () => fetch(a.url).then(r => r.status)));
  return results.map(r => r.status === "fulfilled" ? r.value : String(r.reason.message));
}"#,
    );
    let args = serde_json::json!({ "url": srv.url("/slow?ms=300") }).to_string();
    let mut argv = vec!["run", "many.ts", "--args", &args];
    argv.extend_from_slice(LAB);
    let v = t
        .run_env(&argv, &[("SSL_CERT_FILE", srv.ca_file.to_str().unwrap())])
        .json();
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
    let mut argv = vec!["run", "fetch.ts", "--args", &args, "--timeout-s=1"];
    argv.extend_from_slice(LAB);
    let r = t.run_env(&argv, &[("SSL_CERT_FILE", srv.ca_file.to_str().unwrap())]);
    r.fails_with(4, "wall-clock limit");
    assert!(r.elapsed.as_secs_f64() < 3.0, "took {:?}", r.elapsed);
}

#[test]
fn response_api() {
    let srv = tls_server();
    let t = Tool::new();
    t.file(
        "resp.ts",
        r#"export default async function (a: { url: string }) {
  const r = await fetch(new URL(a.url));
  const c = r.clone();
  const j = await r.json();
  let reused = "";
  try { await r.text(); } catch (e) { reused = e.name; }
  const buf = new Uint8Array(await c.arrayBuffer());
  return { j, reused, len: buf.length, ct: r.headers.get("Content-Type"), has: r.headers.has("content-length"), type: r.type };
}"#,
    );
    let args = serde_json::json!({ "url": srv.url("/json") }).to_string();
    let mut argv = vec!["run", "resp.ts", "--args", &args];
    argv.extend_from_slice(LAB);
    let v = t
        .run_env(&argv, &[("SSL_CERT_FILE", srv.ca_file.to_str().unwrap())])
        .json();
    assert_eq!(v["j"]["items"][2], 3);
    assert_eq!(v["reused"], "TypeError");
    assert_eq!(v["len"], 27);
    assert_eq!(v["ct"], "application/json");
    assert_eq!(v["has"], true);
    assert_eq!(v["type"], "basic");
}
