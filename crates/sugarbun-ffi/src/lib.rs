//! C ABI over the sugarbun engine.
//!
//! * `sugarbun_run` takes a path (source or `.sugar`), prepares it in the
//!   caller, and forks a worker under the grants and limits. Sandboxed.
//! * `sugarbun_bundle` prepares a `.sugar` artifact. No sandbox.
//! * `sugarbun_eval` evaluates one expression in a sandboxed worker, with
//!   the engine's grants and limits. There is no in-process execution path.
//!
//! Strings returned through `char **` out-parameters are owned by the
//! caller and released with `sugarbun_string_free`. Every struct starts
//! with a `version` field that must equal `SUGARBUN_ABI_VERSION`.

#![allow(non_camel_case_types, clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::ptr;
use std::time::Duration;

use sugarbun::{Error, Grants, Limits, RunConfig, StderrMode};

/// Bumped on any incompatible change to the structs or functions below.
pub const SUGARBUN_ABI_VERSION: u32 = 3;

pub const SUGARBUN_OK: i32 = 0;
/// The guest threw, returned a non-JSON value, or never settled.
pub const SUGARBUN_ERR_GUEST: i32 = 1;
/// Bad arguments or grants.
pub const SUGARBUN_ERR_USAGE: i32 = 2;
/// Install, bundle, or a Node built-in check failed.
pub const SUGARBUN_ERR_PREPARE: i32 = 3;
/// The worker hit the memory, CPU, or wall-clock cap.
pub const SUGARBUN_ERR_LIMIT: i32 = 4;
/// The sandbox could not be set up.
pub const SUGARBUN_ERR_SANDBOX: i32 = 5;
/// A NULL pointer, invalid UTF-8, or a struct version mismatch.
pub const SUGARBUN_ERR_INVALID: i32 = -1;
/// sugarbun panicked. A bug.
pub const SUGARBUN_ERR_PANIC: i32 = -2;

/// Grants. Empty lists grant nothing.
#[repr(C)]
pub struct sugarbun_config {
    pub version: u32,
    pub net_hosts: *const *const c_char,
    pub net_host_count: usize,
    pub env_names: *const *const c_char,
    pub env_name_count: usize,
    pub read_prefixes: *const *const c_char,
    pub read_prefix_count: usize,
    /// Lab only: let fetch reach loopback, private, and metadata addresses.
    pub allow_private_net: bool,
    /// PEM files of extra CA certificates for fetch, added to the Mozilla roots.
    pub ca_cert_paths: *const *const c_char,
    pub ca_cert_count: usize,
}

/// Caps for `sugarbun_run` and `sugarbun_eval`. Zero means the default
/// (128 MiB, 1 CPU, 30 s, 1 MiB bodies).
#[repr(C)]
pub struct sugarbun_limits {
    pub version: u32,
    pub memory_mb: u64,
    pub cpus: u32,
    pub timeout_ms: u64,
    /// The sugarbun CLI binary to exec as the worker. NULL means
    /// `$SUGARBUN_CLI`, then `sugarbun` on PATH.
    pub worker_path: *const c_char,
    /// A JSON result longer than this is a limit failure
    /// (`SUGARBUN_ERR_LIMIT`). Zero means the default, 1 MiB.
    pub max_stdout_bytes: u64,
    /// At most this much of the tool's stderr is kept in the error message;
    /// the middle of anything longer is replaced by a marker. Zero means the
    /// default, 1 MiB.
    pub max_stderr_bytes: u64,
    /// Cap on each fetch request and response body, in MiB (1 to 1024).
    /// Zero means the default, 1 MiB.
    pub max_body_mb: u64,
}

/// A prepared `.sugar` artifact. Free with `sugarbun_artifact_free`.
#[repr(C)]
pub struct sugarbun_artifact {
    pub version: u32,
    pub format: u32,
    pub sugarbun_version: *mut c_char,
    pub engine_target: *mut c_char,
    /// Lowercase hex SHA-256 of `bytes`. Informational.
    pub hash: *mut c_char,
    pub code: *mut c_char,
    /// Source map JSON, or NULL.
    pub source_map: *mut c_char,
    /// The canonical `.sugar` file bytes.
    pub bytes: *mut u8,
    pub bytes_len: usize,
}

/// Grants, limits, and the worker binary for `sugarbun_eval`. Each eval
/// runs in a fresh sandboxed worker; nothing is shared between evals.
pub struct sugarbun_engine {
    grants: Grants,
    run: RunLimits,
}

/// What a `sugarbun_limits` turns into.
struct RunLimits {
    limits: Limits,
    worker: PathBuf,
    max_stdout: usize,
    max_stderr: usize,
}

impl RunLimits {
    /// Captured stderr, capped; diagnostics go to the caller's stderr.
    fn config(&self) -> RunConfig {
        RunConfig {
            worker_exe: Some(self.worker.clone()),
            stderr: StderrMode::Capture,
            on_diagnostic: std::sync::Arc::new(|d| eprintln!("{d}")),
            max_stdout_bytes: self.max_stdout,
            max_stderr_bytes: self.max_stderr,
        }
    }
}

thread_local! {
    static LAST_ERROR: RefCell<Option<CString>> = const { RefCell::new(None) };
}

fn cstring(s: &str) -> *mut c_char {
    CString::new(s.replace('\0', "\u{FFFD}"))
        .unwrap()
        .into_raw()
}

fn set_error(out: *mut *mut c_char, msg: &str) {
    LAST_ERROR.with(|e| *e.borrow_mut() = CString::new(msg.replace('\0', "\u{FFFD}")).ok());
    if !out.is_null() {
        unsafe { *out = cstring(msg) };
    }
}

unsafe fn str_arg<'a>(p: *const c_char) -> Result<&'a str, String> {
    if p.is_null() {
        return Err("NULL string argument".into());
    }
    unsafe { CStr::from_ptr(p) }
        .to_str()
        .map_err(|_| "argument is not UTF-8".into())
}

unsafe fn list<'a>(p: *const *const c_char, n: usize) -> Result<Vec<&'a str>, String> {
    if n == 0 {
        return Ok(vec![]);
    }
    if p.is_null() {
        return Err("NULL list with a non-zero count".into());
    }
    (0..n).map(|i| unsafe { str_arg(*p.add(i)) }).collect()
}

unsafe fn grants_from(config: *const sugarbun_config) -> Result<Grants, (i32, String)> {
    let mut g = Grants::default();
    if config.is_null() {
        return Ok(g);
    }
    let c = unsafe { &*config };
    if c.version != SUGARBUN_ABI_VERSION {
        return Err((
            SUGARBUN_ERR_INVALID,
            format!(
                "sugarbun_config.version {} != {SUGARBUN_ABI_VERSION}",
                c.version
            ),
        ));
    }
    let inv = |e: String| (SUGARBUN_ERR_INVALID, e);
    let usage = |e: Error| (e.exit_code(), e.to_string());
    for h in unsafe { list(c.net_hosts, c.net_host_count) }.map_err(inv)? {
        g.add_net_host(h).map_err(usage)?;
    }
    for n in unsafe { list(c.env_names, c.env_name_count) }.map_err(inv)? {
        g.add_env_name(n).map_err(usage)?;
    }
    for p in unsafe { list(c.read_prefixes, c.read_prefix_count) }.map_err(inv)? {
        g.add_read_prefix(p).map_err(usage)?;
    }
    for p in unsafe { list(c.ca_cert_paths, c.ca_cert_count) }.map_err(inv)? {
        g.add_ca_cert(p).map_err(usage)?;
    }
    g.allow_private_net = c.allow_private_net;
    Ok(g)
}

fn guard(error_out: *mut *mut c_char, f: impl FnOnce() -> Result<(), (i32, String)>) -> i32 {
    if !error_out.is_null() {
        unsafe { *error_out = ptr::null_mut() };
    }
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => SUGARBUN_OK,
        Ok(Err((code, msg))) => {
            set_error(error_out, &msg);
            code
        }
        Err(_) => {
            set_error(error_out, "sugarbun panicked");
            SUGARBUN_ERR_PANIC
        }
    }
}

fn find_worker(explicit: *const c_char) -> Result<PathBuf, (i32, String)> {
    if !explicit.is_null() {
        return unsafe { str_arg(explicit) }
            .map(PathBuf::from)
            .map_err(|e| (SUGARBUN_ERR_INVALID, e));
    }
    if let Some(p) = std::env::var_os("SUGARBUN_CLI") {
        return Ok(PathBuf::from(p));
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        let p = dir.join("sugarbun");
        if p.is_file() {
            return Ok(p);
        }
    }
    Err((
        SUGARBUN_ERR_SANDBOX,
        "the sugarbun CLI was not found; set worker_path or SUGARBUN_CLI".into(),
    ))
}

unsafe fn limits_from(limits: *const sugarbun_limits) -> Result<RunLimits, (i32, String)> {
    let mut l = Limits::default();
    let mut worker = ptr::null();
    let (mut max_stdout, mut max_stderr) = (
        sugarbun::supervisor::DEFAULT_MAX_STDOUT,
        sugarbun::supervisor::DEFAULT_MAX_STDERR,
    );
    if !limits.is_null() {
        let lim = unsafe { &*limits };
        if lim.version != SUGARBUN_ABI_VERSION {
            return Err((
                SUGARBUN_ERR_INVALID,
                format!(
                    "sugarbun_limits.version {} != {SUGARBUN_ABI_VERSION}",
                    lim.version
                ),
            ));
        }
        if lim.memory_mb > 0 {
            l.memory_mb = lim.memory_mb;
        }
        if lim.cpus > 0 {
            l.cpus = lim.cpus;
        }
        if lim.timeout_ms > 0 {
            l.timeout = Duration::from_millis(lim.timeout_ms);
        }
        if lim.max_body_mb > 0 {
            l.max_body_mb = lim.max_body_mb;
        }
        worker = lim.worker_path;
        if lim.max_stdout_bytes > 0 {
            max_stdout = usize::try_from(lim.max_stdout_bytes).unwrap_or(usize::MAX);
        }
        if lim.max_stderr_bytes > 0 {
            max_stderr = usize::try_from(lim.max_stderr_bytes).unwrap_or(usize::MAX);
        }
    }
    Ok(RunLimits {
        limits: l,
        worker: find_worker(worker)?,
        max_stdout,
        max_stderr,
    })
}

/// The ABI version this library was built with.
#[unsafe(no_mangle)]
pub extern "C" fn sugarbun_abi_version() -> u32 {
    SUGARBUN_ABI_VERSION
}

/// The sugarbun version string. Static; do not free.
#[unsafe(no_mangle)]
pub extern "C" fn sugarbun_version() -> *const c_char {
    static V: &CStr =
        match CStr::from_bytes_with_nul(concat!(env!("CARGO_PKG_VERSION"), "\0").as_bytes()) {
            Ok(v) => v,
            Err(_) => panic!(),
        };
    V.as_ptr()
}

/// The last error message on this thread, or NULL. Valid until the next
/// sugarbun call on this thread. Do not free.
#[unsafe(no_mangle)]
pub extern "C" fn sugarbun_last_error() -> *const c_char {
    LAST_ERROR.with(|e| {
        e.borrow()
            .as_ref()
            .map(|c| c.as_ptr())
            .unwrap_or(ptr::null())
    })
}

/// Run a source file or a `.sugar` file in a sandboxed worker.
///
/// On success `*json_out` is the JSON return value. On failure `*error_out`
/// (if not NULL) describes it, including the guest's stderr.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_run(
    path: *const c_char,
    grants: *const sugarbun_config,
    limits: *const sugarbun_limits,
    args_json: *const c_char,
    json_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if json_out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "json_out is NULL".into()));
        }
        unsafe { *json_out = ptr::null_mut() };
        let path = unsafe { str_arg(path) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let g = unsafe { grants_from(grants) }?;
        let run = unsafe { limits_from(limits) }?;
        let args = if args_json.is_null() {
            None
        } else {
            Some(unsafe { str_arg(args_json) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?)
        };
        let config = run.config();
        let out = sugarbun::run_with(std::path::Path::new(path), &g, &run.limits, args, &config)
            .map_err(|e| (e.exit_code(), e.to_string()))?;
        unsafe { *json_out = cstring(&out.value_json) };
        Ok(())
    })
}

/// Prepare a `.sugar` artifact from a source entry (lockfile and install
/// checks, confined bundle, both Node checks). No sandbox.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_bundle(
    entry_path: *const c_char,
    out: *mut *mut sugarbun_artifact,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "out is NULL".into()));
        }
        unsafe { *out = ptr::null_mut() };
        let entry = unsafe { str_arg(entry_path) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let a = sugarbun::bundle(std::path::Path::new(entry))
            .map_err(|e| (e.exit_code(), e.to_string()))?;
        let mut bytes = a.to_bytes().into_boxed_slice();
        let bytes_len = bytes.len();
        let bytes_ptr = bytes.as_mut_ptr();
        std::mem::forget(bytes);
        let art = Box::new(sugarbun_artifact {
            version: SUGARBUN_ABI_VERSION,
            format: a.format,
            sugarbun_version: cstring(&a.sugarbun_version),
            engine_target: cstring(&a.engine_target),
            hash: cstring(&a.hash),
            code: cstring(&a.code),
            source_map: a
                .source_map
                .as_deref()
                .map(cstring)
                .unwrap_or(ptr::null_mut()),
            bytes: bytes_ptr,
            bytes_len,
        });
        unsafe { *out = Box::into_raw(art) };
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_artifact_free(artifact: *mut sugarbun_artifact) {
    if artifact.is_null() {
        return;
    }
    let a = unsafe { Box::from_raw(artifact) };
    for p in [
        a.sugarbun_version,
        a.engine_target,
        a.hash,
        a.code,
        a.source_map,
    ] {
        unsafe { sugarbun_string_free(p) };
    }
    if !a.bytes.is_null() {
        drop(unsafe { Box::from_raw(ptr::slice_from_raw_parts_mut(a.bytes, a.bytes_len)) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}

/// An engine with these grants and limits for `sugarbun_eval`. NULL on
/// failure (see `sugarbun_last_error`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_engine_new(
    config: *const sugarbun_config,
    limits: *const sugarbun_limits,
) -> *mut sugarbun_engine {
    let mut result = ptr::null_mut();
    guard(ptr::null_mut(), || {
        let grants = unsafe { grants_from(config) }?;
        let run = unsafe { limits_from(limits) }?;
        result = Box::into_raw(Box::new(sugarbun_engine { grants, run }));
        Ok(())
    });
    result
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_engine_free(engine: *mut sugarbun_engine) {
    if !engine.is_null() {
        drop(unsafe { Box::from_raw(engine) });
    }
}

/// Evaluate one expression in a sandboxed worker under the engine's grants
/// and limits. The value (awaited if it is a promise) comes back as JSON.
/// Blocks until the worker exits; safe to call from several threads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_eval(
    engine: *const sugarbun_engine,
    source: *const c_char,
    json_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if engine.is_null() || json_out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "engine or json_out is NULL".into()));
        }
        unsafe { *json_out = ptr::null_mut() };
        let src = unsafe { str_arg(source) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let e = unsafe { &*engine };
        let out = sugarbun::eval(src, &e.grants, &e.run.limits, &e.run.config())
            .map_err(|err| (err.exit_code(), err.to_string()))?;
        unsafe { *json_out = cstring(&out.value_json) };
        Ok(())
    })
}
