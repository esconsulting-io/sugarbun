//! Native half of the `sugarbun` Python package.
//!
//! `run` and `bundle` spawn the sugarbun CLI. The untrusted script never
//! runs in the Python process: the CLI is the supervisor, and it forks the
//! worker. The GIL is released while the CLI runs, and a pending Python
//! signal (Ctrl-C) kills the run.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use pyo3::exceptions::PyFileNotFoundError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use sha2::{Digest, Sha256};

/// Spawn the CLI and wait, checking for Python signals every 50 ms.
fn spawn_and_wait(py: Python<'_>, cli: &str, argv: &[String]) -> PyResult<(i32, Vec<u8>, Vec<u8>)> {
    let mut child = Command::new(cli)
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            PyFileNotFoundError::new_err(format!("could not start the sugarbun CLI {cli:?}: {e}"))
        })?;
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let status = loop {
        let polled = py.detach(|| {
            let deadline = std::time::Instant::now() + Duration::from_millis(50);
            loop {
                match child.try_wait() {
                    Ok(Some(s)) => return Ok(Some(s)),
                    Ok(None) if std::time::Instant::now() < deadline => {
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
            // Killing the supervisor kills the worker (PR_SET_PDEATHSIG).
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    use std::os::unix::process::ExitStatusExt;
    let code = status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
    Ok((code, stdout, stderr))
}

/// Run the CLI's `run` command. Returns (exit_code, stdout, stderr).
#[pyfunction]
#[pyo3(signature = (cli, path, allow_net, allow_env, allow_read, allow_private_net, args_json, timeout_s, memory_mb, cpu))]
#[allow(clippy::too_many_arguments)]
fn run(
    py: Python<'_>,
    cli: &str,
    path: PathBuf,
    allow_net: Vec<String>,
    allow_env: Vec<String>,
    allow_read: Vec<String>,
    allow_private_net: bool,
    args_json: Option<String>,
    timeout_s: f64,
    memory_mb: u64,
    cpu: u32,
) -> PyResult<(i32, String, String)> {
    let mut argv = vec!["run".to_string(), path.to_string_lossy().into_owned()];
    for (flag, items) in [
        ("--allow-net", &allow_net),
        ("--allow-env", &allow_env),
        ("--allow-read", &allow_read),
    ] {
        if !items.is_empty() {
            argv.push(format!("{flag}={}", items.join(",")));
        }
    }
    if allow_private_net {
        argv.push("--allow-private-net".into());
    }
    if let Some(a) = args_json {
        argv.push(format!("--args={a}"));
    }
    argv.push(format!("--timeout-s={timeout_s}"));
    argv.push(format!("--memory-mb={memory_mb}"));
    argv.push(format!("--cpu={cpu}"));
    let (code, out, err) = spawn_and_wait(py, cli, &argv)?;
    Ok((
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    ))
}

/// Run the CLI's `bundle` command. Returns (exit_code, artifact dict or None, stderr).
#[pyfunction]
fn bundle<'py>(
    py: Python<'py>,
    cli: &str,
    entry: PathBuf,
) -> PyResult<(i32, Option<Bound<'py, PyDict>>, String)> {
    let argv = vec![
        "bundle".to_string(),
        entry.to_string_lossy().into_owned(),
        "-o".into(),
        "-".into(),
    ];
    let (code, out, err) = spawn_and_wait(py, cli, &argv)?;
    let stderr = String::from_utf8_lossy(&err).into_owned();
    if code != 0 {
        return Ok((code, None, stderr));
    }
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
    Ok((code, Some(d), stderr))
}

/// Whether this build includes the in-process Context.
#[pyfunction]
fn has_context() -> bool {
    cfg!(feature = "context")
}

#[cfg(feature = "context")]
mod context {
    use pyo3::exceptions::PyRuntimeError;
    use pyo3::prelude::*;

    /// Trusted, in-process JavaScriptCore. Shares the Python process: no
    /// cgroup, no kill, no fetch. One thread.
    #[pyclass(unsendable, name = "_Context")]
    pub struct Context {
        inner: sugarbun::worker::Embedded,
    }

    #[pymethods]
    impl Context {
        #[new]
        #[pyo3(signature = (allow_env = Vec::new(), allow_read = Vec::new()))]
        fn new(allow_env: Vec<String>, allow_read: Vec<String>) -> PyResult<Self> {
            let mut g = sugarbun::Grants::default();
            for n in &allow_env {
                g.add_env_name(n)
                    .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
            }
            for p in &allow_read {
                g.add_read_prefix(p)
                    .map_err(|e| PyRuntimeError::new_err(e.to_string()))?;
            }
            let inner = sugarbun::worker::Embedded::new(&g).map_err(PyRuntimeError::new_err)?;
            Ok(Context { inner })
        }

        /// Returns the JSON text of the value. Holds the GIL (the context is
        /// tied to this thread).
        fn eval_json(&self, code: &str) -> PyResult<String> {
            self.inner.eval(code).map_err(PyRuntimeError::new_err)
        }
    }
}

#[pymodule]
fn _sugarbun(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(run, m)?)?;
    m.add_function(wrap_pyfunction!(bundle, m)?)?;
    m.add_function(wrap_pyfunction!(has_context, m)?)?;
    #[cfg(feature = "context")]
    m.add_class::<context::Context>()?;
    m.add("VERSION", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
