//! `sugarbun serve`: one warm worker, driven by JSON lines.
//!
//! stdout carries only protocol lines; the guest's console output comes
//! back inside each call's answer. The first line is
//! `{"ready":true,"worker_pid":N,"sugarbun":"X","memory_limit":"cgroup","stateful":false}`.
//! Pass `--stateful` to keep one JavaScript context and loaded module alive
//! across calls (default is a fresh context per call).
//! Then one request per line on stdin, one answer per line on stdout:
//!
//! ```text
//! {"op":"load","path":"tools.sugar","allow_net":["api.example.com"]}
//!     (or "sugar": file text, or "source" + "name" + optional "modules": {name: source};
//!      set "toolkit": false to load a default-export bundle with npm dependencies)
//!   {"ok":true,"hash":"...","tools":[...]}
//! {"op":"call","export":"get_weather","args":{"city":"Oslo"},"timeout_s":30}
//!     (omit "export" for a default-export bundle loaded with "toolkit": false)
//!   {"host_call":{"id":1,"name":"credential","payload":{...}}}     zero or more, then
//!   {"ok":true,"value":<the JSON result>,"stderr":"...","wall_ms":1.2}
//! {"op":"host_result","id":1,"ok":true,"value":{...}}              any time during the call
//! {"op":"close"}
//! ```
//!
//! Binary data travels as standard base64. A host call made with bytes
//! (`sugarbun.hostCall(name, payload, bytes)`) carries `"bytes":"<base64>"`
//! in its `host_call` line, and a `host_result` may carry `"bytes"` too.
//!
//! A `sugarbun.hostStream(name, payload)` opens with
//! `{"host_stream":{"id":2,"name":"...","payload":{...}}}`. Then, until the
//! `host_result` for that id:
//!
//! ```text
//! {"stream_chunk":{"id":2,"data":"<base64>"}}   the guest wrote a chunk
//! {"op":"stream_ack","id":2}                    the host consumed one
//! {"stream_end":{"id":2}}                       the guest closed its side
//! {"stream_error":{"id":2,"error":"..."}}       the guest aborted the stream
//! {"op":"stream_chunk","id":2,"data":"<base64>"}  the host sends a chunk
//! {"stream_credit":{"id":2,"n":1}}              the host may send one more
//! ```
//!
//! Each direction starts with four chunks of credit (`STREAM_WINDOW`) and a
//! chunk decodes to at most 64 KiB. serve sends no more `stream_chunk` lines
//! than the host has acknowledged plus four; a host that sends past its
//! credit gets a `stream_error` and the chunk is dropped. The `host_result`
//! is delivered after the host's chunks before it.
//!
//! Grants: `load` takes `allow_net`, `allow_env`, `allow_read`, `allow_write`,
//! `allow_private_net`, `allow_private_hosts`, and `ca_certs`; a missing key
//! grants nothing. A
//! `call` may carry the same keys: a missing key keeps the load-time grant,
//! a present one (even `[]`) replaces it for that call. Nothing in the
//! bundle grants anything.
//!
//! A failure is `{"ok":false,"exit_code":N,"error":"...","stderr":"...","alive":B}`
//! with the exit codes of `run`. `alive` false means the worker was killed;
//! this process then exits after answering. End of stdin closes the worker
//! and exits.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};
use sugarbun::permissions::{GrantOverrides, NetGrant};
use sugarbun::protocol::{STREAM_CHUNK, STREAM_WINDOW};
use sugarbun::warm::{HostHandler, HostReply, HostStream, WarmWorker, WorkerOptions};
use sugarbun::{Error, Grants, Limits, RunConfig};

fn line(v: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(v.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

fn failure(e: &Error, stderr: &[u8], alive: bool) -> String {
    json!({
        "ok": false,
        "exit_code": e.exit_code(),
        "error": e.to_string(),
        "stderr": String::from_utf8_lossy(stderr),
        "alive": alive,
    })
    .to_string()
}

/// A list of strings, or `None` when the key is missing (or null).
fn strings(req: &Value, key: &str) -> Result<Option<Vec<String>>, Error> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| Error::Usage(format!("{key} must be a list of strings")))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(Error::Usage(format!("{key} must be a list of strings"))),
    }
}

fn overrides(req: &Value) -> Result<GrantOverrides, Error> {
    let net = match strings(req, "allow_net")? {
        None => None,
        Some(hosts) => {
            let mut g = Grants::default();
            for h in hosts {
                g.add_net_host(&h)?;
            }
            Some::<Vec<NetGrant>>(g.net)
        }
    };
    let env_names = match strings(req, "allow_env")? {
        None => None,
        Some(names) => {
            let mut g = Grants::default();
            for n in names {
                g.add_env_name(&n)?;
            }
            Some(g.env_names)
        }
    };
    let read_prefixes = match strings(req, "allow_read")? {
        None => None,
        Some(paths) => {
            let mut g = Grants::default();
            for p in paths {
                g.add_read_prefix(&p)?;
            }
            Some(g.read_prefixes)
        }
    };
    let write_prefixes = match strings(req, "allow_write")? {
        None => None,
        Some(paths) => {
            let mut g = Grants::default();
            for p in paths {
                g.add_write_prefix(&p)?;
            }
            Some(g.write_prefixes)
        }
    };
    let ca_certs = match strings(req, "ca_certs")? {
        None => None,
        Some(paths) => {
            let mut g = Grants::default();
            for c in paths {
                g.add_ca_cert(&c)?;
            }
            Some(g.ca_certs)
        }
    };
    let allow_private_net = match req.get("allow_private_net") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) => Some(*b),
        Some(_) => {
            return Err(Error::Usage(
                "allow_private_net must be true or false".into(),
            ));
        }
    };
    let private_hosts = match strings(req, "allow_private_hosts")? {
        None => None,
        Some(names) => {
            let mut g = Grants::default();
            for n in names {
                g.add_private_host(&n)?;
            }
            Some(g.private_hosts)
        }
    };
    Ok(GrantOverrides {
        net,
        env_names,
        read_prefixes,
        write_prefixes,
        allow_private_net,
        private_hosts,
        ca_certs,
    })
}

fn modules(req: &Value) -> Result<Vec<(String, String)>, Error> {
    match req.get("modules") {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Object(m)) => m
            .iter()
            .map(|(k, v)| {
                v.as_str()
                    .map(|src| (k.clone(), src.to_string()))
                    .ok_or_else(|| Error::Usage("modules maps names to source strings".into()))
            })
            .collect(),
        Some(_) => Err(Error::Usage("modules maps names to source strings".into())),
    }
}

fn load(w: &mut WarmWorker, req: &Value) -> Result<String, Error> {
    let grants = overrides(req)?.apply(&Grants::default());
    let mods = modules(req)?;
    let toolkit = match req.get("toolkit") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(Error::Usage("toolkit must be true or false".into())),
    };
    let artifact = if let Some(p) = req.get("path").and_then(Value::as_str) {
        let path = std::path::Path::new(p);
        if toolkit {
            sugarbun::load_toolkit(path, &mods, &mut |_| {})?
        } else {
            sugarbun::load_module(path, &mut |_| {})?
        }
    } else if let Some(text) = req.get("sugar").and_then(Value::as_str) {
        let a = sugarbun::artifact::parse_sugar(text.as_bytes(), "bundle")?;
        if toolkit && a.tools.is_none() {
            return Err(Error::Usage(
                "the bundle has no toolkit metadata; bundle it with `sugarbun bundle --toolkit`"
                    .into(),
            ));
        }
        a
    } else if let Some(src) = req.get("source").and_then(Value::as_str) {
        let name = req
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(if toolkit { "toolkit.ts" } else { "module.ts" });
        let opts = sugarbun::BundleOptions {
            toolkit,
            modules: mods,
        };
        sugarbun::bundle_source(src, name, &opts, &mut |_| {})?
    } else {
        return Err(Error::Usage(
            "load needs \"path\", \"sugar\", or \"source\"".into(),
        ));
    };
    w.load(&artifact, &grants)?;
    Ok(json!({ "ok": true, "hash": artifact.hash, "tools": w.tools() }).to_string())
}

/// What a `host_result` line answers.
enum Waiting {
    Call(HostReply),
    /// The stream's writer thread, which sends queued chunks and then the
    /// answer, in that order.
    Stream(mpsc::Sender<Out>),
}

/// Work for a stream's writer thread.
enum Out {
    Chunk(Vec<u8>),
    Finish(std::result::Result<Value, String>),
}

/// The host side of one open stream, as the stdin thread sees it.
struct Live {
    /// Chunks the host sent that are not yet passed to the worker.
    queued: Arc<AtomicU32>,
    /// One message per `stream_ack`.
    acks: mpsc::Sender<()>,
    /// The writer thread's queue.
    out: mpsc::Sender<Out>,
}

type Pending = Arc<Mutex<HashMap<u64, Waiting>>>;
type Streams = Arc<Mutex<HashMap<u64, Live>>>;

struct ServeHost<'a> {
    pending: &'a Pending,
    streams: &'a Streams,
    next_id: &'a mut u64,
    /// Each stream's two threads. The call joins them before it prints its
    /// answer, so no line about a stream follows the answer.
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl ServeHost<'_> {
    fn id(&mut self) -> u64 {
        let id = *self.next_id;
        *self.next_id += 1;
        id
    }
}

impl HostHandler for ServeHost<'_> {
    fn call(&mut self, name: &str, payload: Value, reply: HostReply) {
        let id = self.id();
        self.pending
            .lock()
            .unwrap()
            .insert(id, Waiting::Call(reply));
        let _ = line(
            &json!({ "host_call": { "id": id, "name": name, "payload": payload } }).to_string(),
        );
    }

    fn call_bytes(&mut self, name: &str, payload: Value, bytes: Vec<u8>, reply: HostReply) {
        let id = self.id();
        self.pending
            .lock()
            .unwrap()
            .insert(id, Waiting::Call(reply));
        let msg = json!({ "host_call": {
            "id": id, "name": name, "payload": payload, "bytes": B64.encode(&bytes),
        } });
        let _ = line(&msg.to_string());
    }

    fn stream(&mut self, name: &str, payload: Value, stream: HostStream) {
        let id = self.id();
        let stream = Arc::new(stream);
        let (out_tx, out_rx) = mpsc::channel::<Out>();
        let (ack_tx, ack_rx) = mpsc::channel::<()>();
        let queued = Arc::new(AtomicU32::new(0));
        self.streams.lock().unwrap().insert(
            id,
            Live {
                queued: queued.clone(),
                acks: ack_tx,
                out: out_tx.clone(),
            },
        );
        self.pending
            .lock()
            .unwrap()
            .insert(id, Waiting::Stream(out_tx));
        let _ = line(
            &json!({ "host_stream": { "id": id, "name": name, "payload": payload } }).to_string(),
        );

        // Guest to host: pass chunks on while the host has acknowledged
        // enough of them.
        let reader = stream.clone();
        self.threads.push(std::thread::spawn(move || {
            let mut unacked = 0u32;
            loop {
                while unacked >= STREAM_WINDOW {
                    match ack_rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(()) => unacked -= 1,
                        Err(mpsc::RecvTimeoutError::Timeout) if !reader.is_cancelled() => {}
                        _ => return,
                    }
                }
                while ack_rx.try_recv().is_ok() {
                    unacked = unacked.saturating_sub(1);
                }
                let msg = match reader.recv() {
                    Ok(Some(chunk)) => {
                        unacked += 1;
                        json!({ "stream_chunk": { "id": id, "data": B64.encode(&chunk) } })
                    }
                    Ok(None) => {
                        let _ = line(&json!({ "stream_end": { "id": id } }).to_string());
                        return;
                    }
                    Err(e) => {
                        // A call that ended, or a stream the host answered,
                        // needs no error line.
                        if !reader.is_cancelled() && !reader.is_finished() {
                            let _ = line(
                                &json!({ "stream_error": { "id": id, "error": e } }).to_string(),
                            );
                        }
                        return;
                    }
                };
                let _ = line(&msg.to_string());
            }
        }));

        // Host to guest: send queued chunks as the guest takes them, then
        // the answer.
        self.threads.push(std::thread::spawn(move || {
            let mut failed = false;
            while let Ok(out) = out_rx.recv() {
                match out {
                    Out::Chunk(data) => {
                        queued.fetch_sub(1, Ordering::SeqCst);
                        if failed {
                            continue;
                        }
                        match stream.send(&data) {
                            Ok(()) => {
                                let msg = json!({ "stream_credit": { "id": id, "n": 1 } });
                                let _ = line(&msg.to_string());
                            }
                            Err(e) => {
                                failed = true;
                                if !stream.is_cancelled() && !stream.is_finished() {
                                    let msg = json!({ "stream_error": { "id": id, "error": e } });
                                    let _ = line(&msg.to_string());
                                }
                            }
                        }
                    }
                    Out::Finish(result) => {
                        stream.finish(result);
                        return;
                    }
                }
            }
        }));
    }
}

fn host_result(v: &Value) -> std::result::Result<(Value, Vec<u8>), String> {
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(v
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the host call failed")
            .to_string());
    }
    let value = v.get("value").cloned().unwrap_or(Value::Null);
    let bytes = match v.get("bytes") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(b)) => B64
            .decode(b)
            .map_err(|e| format!("the host's bytes are not base64: {e}"))?,
        Some(_) => return Err("the host's bytes must be a base64 string".into()),
    };
    Ok((value, bytes))
}

/// The answer line, and whether the worker is still alive.
fn call(
    w: &mut WarmWorker,
    req: &Value,
    pending: &Pending,
    streams: &Streams,
    next_id: &mut u64,
) -> (String, bool) {
    let parsed = (|| {
        let export = match req.get("export") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(Error::Usage("export must be a string".into())),
        };
        let timeout = req.get("timeout_s").and_then(Value::as_f64).unwrap_or(30.0);
        if !(timeout.is_finite() && timeout > 0.0 && timeout <= 86_400.0) {
            return Err(Error::Usage(
                "timeout_s must be a positive number of seconds".into(),
            ));
        }
        Ok((export, overrides(req)?, Duration::from_secs_f64(timeout)))
    })();
    let (export, grants, timeout) = match parsed {
        Ok(p) => p,
        Err(e) => return (failure(&e, &[], true), true),
    };
    let mut handler = ServeHost {
        pending,
        streams,
        next_id,
        threads: Vec::new(),
    };
    let result = match export {
        Some(export) => {
            let args = req.get("args").cloned().unwrap_or(Value::Null);
            w.call(&export, &args, &grants, timeout, Some(&mut handler))
        }
        None => w.call_default(req.get("args"), &grants, timeout, Some(&mut handler)),
    };
    // Unanswered host calls of this call answer with an error, which a
    // finished call ignores. Dropping a stream's writer channel ends it.
    pending.lock().unwrap().clear();
    streams.lock().unwrap().clear();
    // The call has ended, so each thread stops within one poll of its
    // stream (or as soon as the host reads the line it is writing).
    for t in handler.threads.drain(..) {
        let _ = t.join();
    }
    match result {
        Ok(out) => {
            let stderr = serde_json::to_string(&String::from_utf8_lossy(&out.stderr))
                .expect("a string serializes");
            (
                format!(
                    "{{\"ok\":true,\"value\":{},\"stderr\":{stderr},\"wall_ms\":{:.3}}}",
                    out.value_json,
                    out.wall.as_secs_f64() * 1000.0
                ),
                true,
            )
        }
        Err(e) => (failure(&e.error, &e.stderr, e.worker_alive), e.worker_alive),
    }
}

/// Read stdin on a thread: `host_result` and stream lines are handled at
/// once (a call is running then), everything else goes to the main loop.
fn read_requests(pending: Pending, streams: Streams) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for req in std::io::stdin().lock().lines() {
            let Ok(req) = req else { break };
            let op = serde_json::from_str::<Value>(&req).ok().and_then(|v| {
                let op = v.get("op").and_then(Value::as_str)?.to_string();
                Some((op, v))
            });
            match op {
                Some((op, v)) if op == "host_result" => {
                    let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
                    let waiting = pending.lock().unwrap().remove(&id);
                    match waiting {
                        Some(Waiting::Call(reply)) => reply.send_bytes(host_result(&v)),
                        Some(Waiting::Stream(out)) => {
                            streams.lock().unwrap().remove(&id);
                            let result = host_result(&v).and_then(|(value, bytes)| {
                                if bytes.is_empty() {
                                    Ok(value)
                                } else {
                                    Err("a stream's answer cannot carry bytes; send them as chunks"
                                        .into())
                                }
                            });
                            let _ = out.send(Out::Finish(result));
                        }
                        None => {}
                    }
                }
                Some((op, v)) if op == "stream_ack" => {
                    let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
                    if let Some(live) = streams.lock().unwrap().get(&id) {
                        let _ = live.acks.send(());
                    }
                }
                Some((op, v)) if op == "stream_chunk" => {
                    let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
                    // The lock is dropped before an error line is written,
                    // so a host that is slow to read stdout cannot hold it.
                    let streams_now = streams.lock().unwrap();
                    let Some(live) = streams_now.get(&id) else {
                        continue;
                    };
                    let data = v.get("data").and_then(Value::as_str).map(|d| B64.decode(d));
                    let error = match data {
                        Some(Ok(d)) if d.len() <= STREAM_CHUNK => {
                            if live.queued.fetch_add(1, Ordering::SeqCst) >= STREAM_WINDOW {
                                live.queued.fetch_sub(1, Ordering::SeqCst);
                                Some("the host sent a chunk past its stream credit".to_string())
                            } else {
                                let _ = live.out.send(Out::Chunk(d));
                                None
                            }
                        }
                        Some(Ok(_)) => Some(format!(
                            "a stream chunk must decode to at most {STREAM_CHUNK} bytes"
                        )),
                        _ => Some("a stream chunk needs base64 \"data\"".to_string()),
                    };
                    drop(streams_now);
                    if let Some(e) = error {
                        let _ =
                            line(&json!({ "stream_error": { "id": id, "error": e } }).to_string());
                    }
                }
                _ => {
                    if tx.send(req).is_err() {
                        break;
                    }
                }
            }
        }
    });
    rx
}

pub fn serve(limits: &Limits, config: &RunConfig, stateful: bool) -> Result<ExitCode, Error> {
    let mut w = WarmWorker::spawn(WorkerOptions {
        limits: limits.clone(),
        worker_exe: config.worker_exe.clone(),
        max_stdout_bytes: config.max_stdout_bytes,
        max_stderr_bytes: config.max_stderr_bytes,
        stateful,
    })?;
    line(
        &json!({
            "ready": true,
            "worker_pid": w.pid(),
            "sugarbun": sugarbun::VERSION,
            "memory_limit": w.memory_limit().as_str(),
            "stateful": stateful,
        })
        .to_string(),
    )?;
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let streams: Streams = Arc::new(Mutex::new(HashMap::new()));
    let requests = read_requests(pending.clone(), streams.clone());
    let mut next_id = 1u64;
    for req in requests {
        if req.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&req) {
            Ok(v) => v,
            Err(e) => {
                line(&failure(
                    &Error::Usage(format!("the request is not JSON: {e}")),
                    &[],
                    true,
                ))?;
                continue;
            }
        };
        let (answer, alive) = match req.get("op").and_then(Value::as_str) {
            Some("load") => match load(&mut w, &req) {
                Ok(a) => (a, true),
                Err(e) => (failure(&e, &[], w.alive()), w.alive()),
            },
            Some("call") => call(&mut w, &req, &pending, &streams, &mut next_id),
            Some("close") => break,
            _ => (
                failure(
                    &Error::Usage("op must be load, call, host_result, or close".into()),
                    &[],
                    true,
                ),
                true,
            ),
        };
        line(&answer)?;
        if !alive {
            break;
        }
    }
    w.close();
    Ok(ExitCode::SUCCESS)
}
