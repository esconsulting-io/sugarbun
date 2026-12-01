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
//! Grants: `load` takes `allow_net`, `allow_env`, `allow_read`,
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
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};
use sugarbun::permissions::{GrantOverrides, NetGrant};
use sugarbun::warm::{HostReply, WarmWorker, WorkerOptions};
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

type Pending = Arc<Mutex<HashMap<u64, HostReply>>>;

/// The answer line, and whether the worker is still alive.
fn call(w: &mut WarmWorker, req: &Value, pending: &Pending, next_id: &mut u64) -> (String, bool) {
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
    let mut handler = |name: &str, payload: Value, reply: HostReply| {
        let id = *next_id;
        *next_id += 1;
        pending.lock().unwrap().insert(id, reply);
        let _ = line(
            &json!({ "host_call": { "id": id, "name": name, "payload": payload } }).to_string(),
        );
    };
    let result = match export {
        Some(export) => {
            let args = req.get("args").cloned().unwrap_or(Value::Null);
            w.call(&export, &args, &grants, timeout, Some(&mut handler))
        }
        None => w.call_default(req.get("args"), &grants, timeout, Some(&mut handler)),
    };
    // Unanswered host calls of this call answer with an error, which a
    // finished call ignores.
    pending.lock().unwrap().clear();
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

/// Read stdin on a thread: `host_result` lines answer pending host calls
/// at once (a call is running then), everything else goes to the main loop.
fn read_requests(pending: Pending) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        loop {
            let mut bytes = Vec::new();
            use std::io::Read;
            let cap = 64 * 1024 * 1024;
            let Ok(n) = (&mut input).take(cap + 1).read_until(b'\n', &mut bytes) else {
                break;
            };
            if n == 0 || n as u64 > cap {
                break;
            }
            let Ok(req) = String::from_utf8(bytes) else {
                break;
            };
            if let Ok(v) = serde_json::from_str::<Value>(&req)
                && v.get("op").and_then(Value::as_str) == Some("host_result")
            {
                let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
                if let Some(reply) = pending.lock().unwrap().remove(&id) {
                    let result = if v.get("ok").and_then(Value::as_bool) == Some(true) {
                        Ok(v.get("value").cloned().unwrap_or(Value::Null))
                    } else {
                        Err(v
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("the host call failed")
                            .to_string())
                    };
                    reply.send(result);
                }
                continue;
            }
            if tx.try_send(req).is_err() {
                break;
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
    let requests = read_requests(pending.clone());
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
            Some("call") => call(&mut w, &req, &pending, &mut next_id),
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
