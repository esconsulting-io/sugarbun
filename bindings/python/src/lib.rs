//! Native half of the `sugarbun` Python package.
//!
//! Every call spawns the sugarbun CLI. The untrusted script never runs in
//! the Python process: the CLI is the supervisor, and it forks the worker.
//! The GIL is released while the CLI runs. A pending Python signal (Ctrl-C)
//! cancels the run: the CLI gets SIGTERM, kills the worker's process group,
//! and cleans up. The async API in `__init__.py` uses the same argv.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use pyo3::exceptions::PyFileNotFoundError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use sha2::{Digest, Sha256};

/// SIGTERM, then SIGKILL if the CLI has not exited after `grace`.
fn cancel(child: &mut Child, grace: Duration) {
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Bytes Python keeps beyond the caps it passes to the CLI, for the CLI's
/// own messages (diagnostics, the error line, the truncation marker).
const SLACK: usize = 64 * 1024;

/// Read `r` to EOF keeping at most `cap` bytes; true if there was more.
fn read_capped(mut r: impl Read, cap: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut over = false;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let room = cap.saturating_sub(kept.len());
                kept.extend_from_slice(&buf[..n.min(room)]);
                over |= n > room;
            }
        }
    }
    (kept, over)
}

/// Spawn the CLI and wait with the GIL released, checking for Python
/// signals every 50 ms. Both pipes are read continuously and neither is kept
/// past its cap. Returns (exit_code, stdout, stderr, stdout_over_cap).
#[pyfunction]
#[pyo3(signature = (cli, argv, max_stdout_bytes = 1024 * 1024, max_stderr_bytes = 1024 * 1024, stdin = None))]
fn spawn(
    py: Python<'_>,
    cli: &str,
    argv: Vec<String>,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
    stdin: Option<Vec<u8>>,
) -> PyResult<(i32, Vec<u8>, String, bool)> {
    let mut child = Command::new(cli)
        .args(&argv)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            PyFileNotFoundError::new_err(format!("could not start the sugarbun CLI {cli:?}: {e}"))
        })?;
    if let (Some(input), Some(mut pipe)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = pipe.write_all(&input);
        });
    }
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || read_capped(out, max_stdout_bytes));
    let t_err =
        std::thread::spawn(move || read_capped(err, max_stderr_bytes.saturating_add(SLACK)));
    let status = loop {
        let polled = py.detach(|| {
            let deadline = Instant::now() + Duration::from_millis(50);
            loop {
                match child.try_wait() {
                    Ok(Some(s)) => return Ok(Some(s)),
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(1))
                    }
                    Ok(None) => return Ok(None),
                    Err(e) => return Err(e),
                }
            }
        })?;
        if let Some(s) = polled {
            break s;
        }
        if let Err(e) = py.check_signals() {
            py.detach(|| cancel(&mut child, Duration::from_secs(5)));
            return Err(e);
        }
    };
    let (stdout, stdout_over) = t_out.join().unwrap_or_default();
    let (stderr, _) = t_err.join().unwrap_or_default();
    use std::os::unix::process::ExitStatusExt;
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    Ok((
        code,
        stdout,
        String::from_utf8_lossy(&stderr).into_owned(),
        stdout_over,
    ))
}

/// The CLI argv for `run` (target is a path) or `eval` (target is code).
#[pyfunction]
#[pyo3(signature = (command, target, allow_net, allow_env, allow_read, allow_private_net, ca_certs, args_json, timeout_s, memory_mb, cpu, max_stdout_bytes, max_stderr_bytes, max_body_mb=1, export=None, allow_private_hosts=Vec::new(), allow_write=Vec::new(), max_write_mb=16))]
#[allow(clippy::too_many_arguments)]
fn argv(
    command: &str,
    target: String,
    allow_net: Vec<String>,
    allow_env: Vec<String>,
    allow_read: Vec<String>,
    allow_private_net: bool,
    ca_certs: Vec<String>,
    args_json: Option<String>,
    timeout_s: f64,
    memory_mb: u64,
    cpu: u32,
    max_stdout_bytes: usize,
    max_stderr_bytes: usize,
    max_body_mb: u64,
    export: Option<String>,
    allow_private_hosts: Vec<String>,
    allow_write: Vec<String>,
    max_write_mb: u64,
) -> PyResult<Vec<String>> {
    if command != "run" && command != "eval" {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "command must be run or eval",
        ));
    }
    let mut argv = vec![command.to_string()];
    for (flag, items) in [
        ("--allow-net", &allow_net),
        ("--allow-env", &allow_env),
        ("--allow-read", &allow_read),
        ("--allow-write", &allow_write),
        ("--allow-private-host", &allow_private_hosts),
    ] {
        if !items.is_empty() {
            argv.push(format!("{flag}={}", items.join(",")));
        }
    }
    for ca in &ca_certs {
        argv.push(format!("--ca-cert={ca}"));
    }
    if allow_private_net {
        argv.push("--allow-private-net".into());
    }
    if let Some(e) = export {
        if command != "run" {
            return Err(pyo3::exceptions::PyValueError::new_err(
                "export applies to run only",
            ));
        }
        argv.push(format!("--export={e}"));
    }
    if let Some(a) = args_json {
        argv.push(format!("--args={a}"));
    }
    argv.push(format!("--timeout-s={timeout_s}"));
    argv.push(format!("--memory-mb={memory_mb}"));
    argv.push(format!("--cpu={cpu}"));
    argv.push(format!("--max-stdout-bytes={max_stdout_bytes}"));
    argv.push(format!("--max-stderr-bytes={max_stderr_bytes}"));
    argv.push(format!("--max-body-mb={max_body_mb}"));
    argv.push(format!("--max-write-mb={max_write_mb}"));
    argv.extend(["--".into(), target]);
    Ok(argv)
}

/// The artifact dict for the bytes `sugarbun bundle -o -` printed.
#[pyfunction]
fn artifact<'py>(py: Python<'py>, out: Vec<u8>) -> PyResult<Bound<'py, PyDict>> {
    let v: serde_json::Value = serde_json::from_slice(&out).map_err(|e| {
        pyo3::exceptions::PyRuntimeError::new_err(format!(
            "bundle output is not a .sugar file: {e}"
        ))
    })?;
    let d = PyDict::new(py);
    d.set_item("hash", format!("{:x}", Sha256::digest(&out)))?;
    d.set_item("format", v["format"].as_u64())?;
    d.set_item("sugarbun_version", v["sugarbun"].as_str())?;
    d.set_item("engine_target", v["engine_target"].as_str())?;
    d.set_item("code", v["code"].as_str())?;
    d.set_item("source_map", v["source_map"].to_string())?;
    d.set_item("bytes", pyo3::types::PyBytes::new(py, &out))?;
    d.set_item(
        "tools_json",
        v.get("toolkit").map(|t| t["tools"].to_string()),
    )?;
    Ok(d)
}

/// The CLI argv for `bundle` to stdout. `entry` "-" reads the source from
/// stdin, named `name`.
#[pyfunction]
#[pyo3(signature = (entry, toolkit = false, name = None))]
fn bundle_argv(entry: PathBuf, toolkit: bool, name: Option<String>) -> Vec<String> {
    let mut argv = vec!["bundle".into(), "-o".into(), "-".into()];
    if toolkit {
        argv.push("--toolkit".into());
    }
    if let Some(n) = name {
        argv.push(format!("--name={n}"));
    }
    argv.extend(["--".into(), entry.to_string_lossy().into_owned()]);
    argv
}

#[pymodule]
fn _sugarbun(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(spawn, m)?)?;
    m.add_function(wrap_pyfunction!(argv, m)?)?;
    m.add_function(wrap_pyfunction!(bundle_argv, m)?)?;
    m.add_function(wrap_pyfunction!(artifact, m)?)?;
    m.add("VERSION", env!("CARGO_PKG_VERSION"))?;
    m.add("SLACK", SLACK)?;
    Ok(())
}
