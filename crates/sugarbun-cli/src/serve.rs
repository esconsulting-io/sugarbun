//! `sugarbun serve`: one warm worker, driven by JSON lines.
//!
//! stdout carries only protocol lines; the guest's console output comes
//! back inside each call's answer. The first line is
//! `{"ready":true,"worker_pid":N,"sugarbun":"X"}`. Then one request per
//! line on stdin, one answer per line on stdout, in order:
//!
//! ```text
//! {"op":"load","path":"tools.sugar"}            (or "sugar": file text, or "source" + "name")
//!   {"ok":true,"hash":"...","tools":[...]}
//! {"op":"call","export":"get_weather","args":{"city":"Oslo"},
//!  "allow_net":[],"allow_env":[],"allow_read":[],"timeout_s":30}
//!   {"ok":true,"value":<the JSON result>,"stderr":"...","wall_ms":1.2}
//! {"op":"close"}
//! ```
//!
//! A failure is `{"ok":false,"exit_code":N,"error":"...","stderr":"...","alive":B}`
//! with the exit codes of `run`. `alive` false means the worker was killed;
//! this process then exits after answering. End of stdin closes the worker
//! and exits.

use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Value, json};
use sugarbun::warm::{WarmWorker, WorkerOptions};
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

fn strings(req: &Value, key: &str) -> Result<Vec<String>, Error> {
    match req.get(key) {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| Error::Usage(format!("{key} must be a list of strings")))
            })
            .collect(),
        Some(_) => Err(Error::Usage(format!("{key} must be a list of strings"))),
    }
}

fn call_grants(req: &Value) -> Result<Grants, Error> {
    let mut g = Grants::default();
    for h in strings(req, "allow_net")? {
        g.add_net_host(&h)?;
    }
    for n in strings(req, "allow_env")? {
        g.add_env_name(&n)?;
    }
    for p in strings(req, "allow_read")? {
        g.add_read_prefix(&p)?;
    }
    for c in strings(req, "ca_certs")? {
        g.add_ca_cert(&c)?;
    }
    g.allow_private_net = req
        .get("allow_private_net")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(g)
}

fn load(w: &mut WarmWorker, req: &Value) -> Result<String, Error> {
    let artifact = if let Some(p) = req.get("path").and_then(Value::as_str) {
        sugarbun::load_toolkit(std::path::Path::new(p), &mut |_| {})?
    } else if let Some(text) = req.get("sugar").and_then(Value::as_str) {
        sugarbun::artifact::parse_sugar(text.as_bytes(), "bundle")?
    } else if let Some(src) = req.get("source").and_then(Value::as_str) {
        let name = req
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("toolkit.ts");
        sugarbun::bundle_source(src, name, true, &mut |_| {})?
    } else {
        return Err(Error::Usage(
            "load needs \"path\", \"sugar\", or \"source\"".into(),
        ));
    };
    w.load(&artifact)?;
    Ok(json!({ "ok": true, "hash": artifact.hash, "tools": w.tools() }).to_string())
}

/// The answer line, and whether the worker is still alive.
fn call(w: &mut WarmWorker, req: &Value) -> (String, bool) {
    let parsed = (|| {
        let export = req
            .get("export")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Usage("call needs \"export\"".into()))?
            .to_string();
        let timeout = req.get("timeout_s").and_then(Value::as_f64).unwrap_or(30.0);
        if !(timeout.is_finite() && timeout > 0.0 && timeout <= 86_400.0) {
            return Err(Error::Usage(
                "timeout_s must be a positive number of seconds".into(),
            ));
        }
        Ok((export, call_grants(req)?, Duration::from_secs_f64(timeout)))
    })();
    let (export, grants, timeout) = match parsed {
        Ok(p) => p,
        Err(e) => return (failure(&e, &[], true), true),
    };
    let args = req.get("args").cloned().unwrap_or(Value::Null);
    match w.call(&export, &args, &grants, timeout) {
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

pub fn serve(limits: &Limits, config: &RunConfig) -> Result<ExitCode, Error> {
    let mut w = WarmWorker::spawn(WorkerOptions {
        limits: limits.clone(),
        worker_exe: config.worker_exe.clone(),
        max_stdout_bytes: config.max_stdout_bytes,
        max_stderr_bytes: config.max_stderr_bytes,
    })?;
    line(
        &json!({ "ready": true, "worker_pid": w.pid(), "sugarbun": sugarbun::VERSION }).to_string(),
    )?;
    let stdin = std::io::stdin();
    for req in stdin.lock().lines() {
        let Ok(req) = req else { break };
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
            Some("call") => call(&mut w, &req),
            Some("close") => break,
            _ => (
                failure(
                    &Error::Usage("op must be load, call, or close".into()),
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
