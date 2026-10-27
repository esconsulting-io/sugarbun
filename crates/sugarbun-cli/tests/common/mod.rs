#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

pub const BIN: &str = env!("CARGO_BIN_EXE_sugarbun");

pub struct Run {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    pub elapsed: Duration,
}

impl Run {
    pub fn ok(&self) -> &str {
        assert_eq!(
            self.code, 0,
            "expected success\nstdout: {}\nstderr: {}",
            self.stdout, self.stderr
        );
        &self.stdout
    }
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(self.ok())
            .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?}", self.stdout))
    }
    pub fn fails_with(&self, code: i32, needle: &str) {
        assert_eq!(
            self.code, code,
            "exit code\nstdout: {}\nstderr: {}",
            self.stdout, self.stderr
        );
        assert!(
            self.stdout.is_empty(),
            "stdout must be empty on failure, got {:?}",
            self.stdout
        );
        assert!(
            self.stderr.contains(needle),
            "stderr should mention {needle:?}, got:\n{}",
            self.stderr
        );
    }
}

/// Isolated runs need a delegated cgroup on Linux. CI and the VM provide one
/// with `scripts/setup-cgroup.sh -- cargo test`.
pub fn require_cgroup() {
    if !cfg!(target_os = "linux") {
        return;
    }
    static CHECK: Once = Once::new();
    CHECK.call_once(|| {
        if std::env::var_os("SUGARBUN_CGROUP").is_none() {
            panic!("SUGARBUN_CGROUP is not set. Run the tests with: scripts/setup-cgroup.sh -- cargo test");
        }
    });
}

pub fn sugarbun(args: &[&str], cwd: &Path, env: &[(&str, &str)]) -> Run {
    require_cgroup();
    let mut cmd = Command::new(BIN);
    cmd.args(args).current_dir(cwd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let t = Instant::now();
    let out: Output = cmd.output().expect("spawn sugarbun");
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        elapsed: t.elapsed(),
    }
}

pub struct Tool {
    pub dir: tempfile::TempDir,
}

impl Tool {
    pub fn new() -> Self {
        Tool {
            dir: tempfile::tempdir().unwrap(),
        }
    }
    pub fn path(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }
    pub fn file(&self, name: &str, body: &str) -> &Self {
        let p = self.dir.path().join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
        self
    }
    pub fn run(&self, args: &[&str]) -> Run {
        sugarbun(args, self.dir.path(), &[])
    }
    pub fn run_env(&self, args: &[&str], env: &[(&str, &str)]) -> Run {
        sugarbun(args, self.dir.path(), env)
    }
}

/// A TCP tarpit: it accepts connections and holds them open without ever
/// speaking TLS, so each `fetch` sits in the handshake until the connect
/// timeout. Returns its port and a live count of held connections.
pub fn tarpit() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let held = Arc::new(AtomicUsize::new(0));
    let h = held.clone();
    std::thread::spawn(move || {
        let mut keep = Vec::new();
        for stream in listener.incoming().flatten() {
            h.fetch_add(1, Ordering::SeqCst);
            keep.push(stream); // never read, never write, never close
        }
    });
    (port, held)
}

/// Threads in a process, from `/proc/<pid>/task`.
pub fn thread_count(pid: u32) -> usize {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .map(|d| d.count())
        .unwrap_or(0)
}

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A local HTTPS server on 127.0.0.1 for `localhost`, signed by a throwaway
/// CA. Pass `ca_file` to the parent with `--ca-cert`.
pub struct TlsServer {
    pub port: u16,
    pub ca_file: PathBuf,
    /// Connections on `/trickle` whose client went away mid-body.
    pub broken: Arc<AtomicUsize>,
    /// The mock Cursor Cloud Agents API under `/v1/agents`.
    pub cursor: Arc<Mutex<CursorMock>>,
    _dir: tempfile::TempDir,
}

/// A stand-in for the few Cloud Agents API routes the reviewer example
/// uses. One agent, `bc-mock`, with one run, `run-mock`. The run reports
/// RUNNING until it has been polled `finish_after_polls` times, then
/// `final_status` with `result`.
pub struct CursorMock {
    pub finish_after_polls: usize,
    pub final_status: String,
    pub result: String,
    pub created: Vec<serde_json::Value>,
    pub polls: usize,
    pub cancelled: usize,
    pub archived: usize,
}

impl Default for CursorMock {
    fn default() -> Self {
        CursorMock {
            finish_after_polls: 2,
            final_status: "FINISHED".into(),
            result: String::new(),
            created: vec![],
            polls: 0,
            cancelled: 0,
            archived: 0,
        }
    }
}

impl TlsServer {
    pub fn url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.port)
    }

    /// `--ca-cert` for this server's CA.
    pub fn ca_flag(&self) -> String {
        format!("--ca-cert={}", self.ca_file.display())
    }

    /// Grants for a run against this server: the exact port, the lab flag
    /// (it is on loopback), and its CA.
    pub fn lab(&self) -> Vec<String> {
        vec![
            format!("--allow-net=localhost:{}", self.port),
            "--allow-private-net".into(),
            self.ca_flag(),
        ]
    }
}

pub fn tls_server() -> TlsServer {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".to_string()])
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();

    let dir = tempfile::tempdir().unwrap();
    let ca_file = dir.path().join("ca.pem");
    std::fs::write(&ca_file, ca_cert.pem()).unwrap();

    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(leaf_key.serialize_der().into()),
        )
        .unwrap();
    let config = Arc::new(config);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let broken = Arc::new(AtomicUsize::new(0));
    let cursor = Arc::new(Mutex::new(CursorMock::default()));
    let b = broken.clone();
    let c = cursor.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let config = config.clone();
            let b = b.clone();
            let c = c.clone();
            std::thread::spawn(move || {
                let conn = rustls::ServerConnection::new(config).unwrap();
                let mut tls = rustls::StreamOwned::new(conn, stream);
                let _ = serve_one(&mut tls, port, &b, &c);
            });
        }
    });
    TlsServer {
        port,
        ca_file,
        broken,
        cursor,
        _dir: dir,
    }
}

fn serve_one<S: Read + Write>(
    s: &mut S,
    port: u16,
    broken: &AtomicUsize,
    cursor: &Mutex<CursorMock>,
) -> std::io::Result<()> {
    let mut reader = BufReader::new(&mut *s);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers = Vec::new();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        reader.read_line(&mut h)?;
        let h = h.trim_end().to_string();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().unwrap_or(0);
            }
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body)?;
    drop(reader);
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let q = |k: &str| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
            .map(str::to_string)
    };
    let (status, extra, payload): (u16, Vec<(String, String)>, Vec<u8>) = match path {
        "/json" => (200, vec![], br#"{"items":[1,2,3],"ok":true}"#.to_vec()),
        "/echo" => {
            let v = serde_json::json!({
                "method": method,
                "headers": headers.iter().cloned().collect::<std::collections::BTreeMap<_, _>>(),
                "body": String::from_utf8_lossy(&body),
            });
            (200, vec![], v.to_string().into_bytes())
        }
        "/redirect" => {
            let to = q("to").unwrap_or_else(|| "/json".into());
            let to = to
                .replace("%3A", ":")
                .replace("%2F", "/")
                .replace("PORT", &port.to_string());
            (302, vec![("location".into(), to)], vec![])
        }
        "/loop" => (302, vec![("location".into(), "/loop".into())], vec![]),
        "/big" => (200, vec![], vec![b'x'; 2 * 1024 * 1024]),
        "/stats" => (
            200,
            vec![],
            format!("{{\"broken\":{}}}", broken.load(Ordering::SeqCst)).into_bytes(),
        ),
        "/trickle" => {
            // 100 KB at 100 bytes per 20 ms: about 20 s unless the client leaves.
            let head = "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: 100000\r\nconnection: close\r\n\r\n";
            s.write_all(head.as_bytes())?;
            s.flush()?;
            for _ in 0..1000 {
                std::thread::sleep(Duration::from_millis(20));
                if s.write_all(&[b'x'; 100]).and_then(|_| s.flush()).is_err() {
                    broken.fetch_add(1, Ordering::SeqCst);
                    return Ok(());
                }
            }
            return Ok(());
        }
        "/slow" => {
            let ms: u64 = q("ms").and_then(|m| m.parse().ok()).unwrap_or(1000);
            std::thread::sleep(Duration::from_millis(ms));
            (200, vec![], b"\"slow\"".to_vec())
        }
        "/v1/chat/completions" => chat_completion(&body, &headers),
        p if p.starts_with("/v1/agents") => cursor_api(&method, p, &body, &headers, cursor),
        _ => (404, vec![], b"{}".to_vec()),
    };
    let mut resp = format!(
        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
        payload.len()
    );
    if !extra.iter().any(|(k, _)| k == "content-type") {
        resp.push_str("content-type: application/json\r\n");
    }
    for (k, v) in extra {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str("\r\n");
    s.write_all(resp.as_bytes())?;
    s.write_all(&payload)?;
    s.flush()
}

fn cursor_api(
    method: &str,
    path: &str,
    body: &[u8],
    headers: &[(String, String)],
    cursor: &Mutex<CursorMock>,
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    use serde_json::json;
    let auth = headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .map(|(_, v)| v.as_str());
    if auth != Some("Bearer test-key") {
        let e = json!({"error": {"code": "unauthorized", "message": "Invalid API key"}});
        return (401, vec![], e.to_string().into_bytes());
    }
    let mut m = cursor.lock().unwrap();
    let run = |status: &str, m: &CursorMock| {
        let mut r = json!({"id": "run-mock", "agentId": "bc-mock", "status": status,
                           "createdAt": "2026-10-27T00:00:00.000Z", "updatedAt": "2026-10-27T00:00:00.000Z"});
        if status == m.final_status {
            r["durationMs"] = json!(1234);
            r["result"] = json!(m.result);
        }
        r
    };
    let v = match (method, path) {
        ("POST", "/v1/agents") => {
            m.created
                .push(serde_json::from_slice(body).unwrap_or_default());
            json!({"agent": {"id": "bc-mock", "status": "ACTIVE", "url": "https://cursor.com/agents/bc-mock",
                             "latestRunId": "run-mock"},
                   "run": run("CREATING", &m)})
        }
        ("GET", "/v1/agents/bc-mock/runs/run-mock") => {
            m.polls += 1;
            if m.polls >= m.finish_after_polls {
                run(&m.final_status.clone(), &m)
            } else {
                run("RUNNING", &m)
            }
        }
        ("POST", "/v1/agents/bc-mock/runs/run-mock/cancel") => {
            m.cancelled += 1;
            json!({"id": "run-mock"})
        }
        ("POST", "/v1/agents/bc-mock/archive") => {
            m.archived += 1;
            json!({"id": "bc-mock"})
        }
        _ => {
            let e = json!({"error": {"code": "not_found", "message": "no such route"}});
            return (404, vec![], e.to_string().into_bytes());
        }
    };
    (200, vec![], v.to_string().into_bytes())
}

/// A tiny OpenAI-compatible chat completions endpoint for the AI SDK tests.
/// It calls the `add` tool when tools are offered and no tool result is in
/// the conversation yet, answers JSON when a response format is requested,
/// and streams server-sent events when asked to.
fn chat_completion(
    body: &[u8],
    headers: &[(String, String)],
) -> (u16, Vec<(String, String)>, Vec<u8>) {
    use serde_json::json;
    let req: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let auth = headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .map(|(_, v)| v.as_str());
    if auth != Some("Bearer test-key") {
        return (401, vec![], br#"{"error":{"message":"bad key"}}"#.to_vec());
    }
    let usage = json!({"prompt_tokens": 3, "completion_tokens": 2, "total_tokens": 5});
    if req["stream"] == true {
        let chunk = |delta: serde_json::Value, finish: serde_json::Value| {
            json!({"id": "c1", "object": "chat.completion.chunk", "created": 0, "model": "mock",
                   "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
        };
        let mut events = vec![chunk(
            json!({"role": "assistant", "content": ""}),
            json!(null),
        )];
        for piece in ["one, ", "two, ", "three"] {
            events.push(chunk(json!({"content": piece}), json!(null)));
        }
        let mut last = chunk(json!({}), json!("stop"));
        last["usage"] = usage;
        events.push(last);
        let mut sse = String::new();
        for e in events {
            sse.push_str(&format!("data: {e}\n\n"));
        }
        sse.push_str("data: [DONE]\n\n");
        return (
            200,
            vec![("content-type".into(), "text/event-stream".into())],
            sse.into_bytes(),
        );
    }
    let has_tool_result = req["messages"]
        .as_array()
        .is_some_and(|m| m.iter().any(|m| m["role"] == "tool"));
    let (message, finish) = if req.get("response_format").is_some() {
        (
            json!({"role": "assistant", "content": r#"{"city":"Tokyo","country":"Japan","population":37000000}"#}),
            "stop",
        )
    } else if req.get("tools").is_some() && !has_tool_result {
        (
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "id": "call_1", "type": "function",
                "function": {"name": "add", "arguments": r#"{"a":1234,"b":5678}"#}}]}),
            "tool_calls",
        )
    } else {
        (json!({"role": "assistant", "content": "6912"}), "stop")
    };
    let v = json!({"id": "c1", "object": "chat.completion", "created": 0, "model": "mock",
                   "choices": [{"index": 0, "message": message, "finish_reason": finish}],
                   "usage": usage});
    (200, vec![], v.to_string().into_bytes())
}
