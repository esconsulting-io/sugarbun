//! C ABI over the sugarbun engine.
//!
//! * `sugarbun_run` takes a path (source or `.sugar`), prepares it in the
//!   caller, and forks a worker under the grants and limits. Sandboxed.
//! * `sugarbun_bundle` prepares a `.sugar` artifact. No sandbox.
//! * `sugarbun_eval` evaluates one expression under the engine's grants and
//!   limits. On Linux and macOS that is a sandboxed worker. On Android the
//!   expression runs in-process; see `docs/android.md`.
//! * `sugarbun_inspect` and `sugarbun_inspect_source` read a toolkit's tools
//!   without running it. `sugarbun_run_export` calls one tool.
//! * `sugarbun_worker_*` keep one warm worker process bound to one toolkit
//!   bundle; every call runs in a fresh JavaScript global context.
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
pub const SUGARBUN_ABI_VERSION: u32 = 6;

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
    /// Granted host names that may resolve to loopback, private, and
    /// metadata addresses while `allow_private_net` is false; every other
    /// granted host stays public-only. Each name also needs a `net_hosts`
    /// entry. IP literals are refused.
    pub private_hosts: *const *const c_char,
    pub private_host_count: usize,
    /// Directories or single regular files the guest may change through
    /// `sugarbun.writeText`, `writeBytes`, `appendText`, `insertLines`,
    /// `mkdir`, `remove` and `rename`. The parent performs every write;
    /// broad paths (`/`, one-level paths, home, system trees) are refused.
    pub write_prefixes: *const *const c_char,
    pub write_prefix_count: usize,
}

/// Caps for `sugarbun_run` and `sugarbun_eval`. Zero means the default
/// (128 MiB, 1 CPU, 30 s, 1 MiB bodies, 16 MiB of writes).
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
    /// Total MiB written through write grants per run, or per call on a
    /// warm worker (1 to 1024). Zero means the default, 16 MiB.
    pub max_write_mb: u64,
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
    /// A toolkit bundle's tools as a JSON array of tool previews, or NULL.
    pub tools_json: *mut c_char,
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
    /// The CLI to exec. Android runs in-process and does not read this.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    worker: PathBuf,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    max_stdout: usize,
    #[cfg_attr(target_os = "android", allow(dead_code))]
    max_stderr: usize,
}

impl RunLimits {
    /// Captured stderr, capped; diagnostics go to the caller's stderr.
    #[cfg_attr(target_os = "android", allow(dead_code))]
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
    for p in unsafe { list(c.write_prefixes, c.write_prefix_count) }.map_err(inv)? {
        g.add_write_prefix(p).map_err(usage)?;
    }
    for p in unsafe { list(c.ca_cert_paths, c.ca_cert_count) }.map_err(inv)? {
        g.add_ca_cert(p).map_err(usage)?;
    }
    for h in unsafe { list(c.private_hosts, c.private_host_count) }.map_err(inv)? {
        g.add_private_host(h).map_err(usage)?;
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

#[cfg_attr(target_os = "android", allow(dead_code))]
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
        if lim.max_write_mb > 0 {
            l.max_write_mb = lim.max_write_mb;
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
        #[cfg(target_os = "android")]
        worker: {
            let _ = worker;
            PathBuf::new()
        },
        #[cfg(not(target_os = "android"))]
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

/// Run a source file or a `.sugar` file.
///
/// On Linux and macOS this is a sandboxed worker. On Android it runs
/// in-process, and grants are not enforced. On success `*json_out` is the
/// JSON return value. On failure `*error_out` (if not NULL) describes it,
/// including the guest's stderr on Linux and macOS.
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
        #[cfg(target_os = "android")]
        let value_json = {
            let _ = g;
            sugarbun::embed::run_file(std::path::Path::new(path), args, &run.limits)
                .map_err(|e| (e.exit_code(), e.to_string()))?
        };
        #[cfg(not(target_os = "android"))]
        let value_json = {
            let config = run.config();
            sugarbun::run_with(std::path::Path::new(path), &g, &run.limits, args, &config)
                .map_err(|e| (e.exit_code(), e.to_string()))?
                .value_json
        };
        unsafe { *json_out = cstring(&value_json) };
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
        unsafe { *out = artifact_out(&a) };
        Ok(())
    })
}

fn artifact_out(a: &sugarbun::BundleArtifact) -> *mut sugarbun_artifact {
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
        tools_json: a
            .tools
            .as_ref()
            .map(|t| cstring(&serde_json::to_string(t).expect("tools serialize")))
            .unwrap_or(ptr::null_mut()),
    });
    Box::into_raw(art)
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
        a.tools_json,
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

/// Evaluate one expression under the engine's grants and limits. The value
/// (awaited if it is a promise) comes back as JSON.
///
/// On Linux and macOS this runs in a sandboxed worker and blocks until that
/// worker exits; it is safe to call from several threads. On Android there
/// is no worker subprocess: the expression runs in this process on the
/// calling thread. The memory mechanism is the JavaScriptCore heap option,
/// which jsc-android 2026004.0.1 records and does not enforce.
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
        #[cfg(target_os = "android")]
        let value_json = {
            let _ = &e.grants;
            sugarbun::embed::eval_expression(src, &e.run.limits)
                .map_err(|err| (err.exit_code(), err.to_string()))?
        };
        #[cfg(not(target_os = "android"))]
        let value_json = sugarbun::eval(src, &e.grants, &e.run.limits, &e.run.config())
            .map_err(|err| (err.exit_code(), err.to_string()))?
            .value_json;
        unsafe { *json_out = cstring(&value_json) };
        Ok(())
    })
}

/// The embedder's virtual modules: an import of exactly `names[i]` bundles
/// `sources[i]` (TypeScript or JavaScript). In a toolkit these are the only
/// bare imports allowed. `sources` may be NULL where only names matter
/// (`sugarbun_inspect`).
#[repr(C)]
pub struct sugarbun_modules {
    pub version: u32,
    pub names: *const *const c_char,
    pub sources: *const *const c_char,
    pub count: usize,
}

unsafe fn modules_from(m: *const sugarbun_modules) -> Result<Vec<(String, String)>, (i32, String)> {
    if m.is_null() {
        return Ok(vec![]);
    }
    let m = unsafe { &*m };
    if m.version != SUGARBUN_ABI_VERSION {
        return Err((
            SUGARBUN_ERR_INVALID,
            format!(
                "sugarbun_modules.version {} != {SUGARBUN_ABI_VERSION}",
                m.version
            ),
        ));
    }
    let inv = |e: String| (SUGARBUN_ERR_INVALID, e);
    let names = unsafe { list(m.names, m.count) }.map_err(inv)?;
    let sources = if m.sources.is_null() {
        vec![""; names.len()]
    } else {
        unsafe { list(m.sources, m.count) }.map_err(inv)?
    };
    Ok(names
        .into_iter()
        .zip(sources)
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect())
}

/// Bundle a toolkit: inspect the entry (its errors fail the bundle), apply
/// the toolkit import policy, and record the tools in the artifact.
/// `modules` may be NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_bundle_toolkit(
    entry_path: *const c_char,
    modules: *const sugarbun_modules,
    out: *mut *mut sugarbun_artifact,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "out is NULL".into()));
        }
        unsafe { *out = ptr::null_mut() };
        let entry = unsafe { str_arg(entry_path) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let opts = sugarbun::BundleOptions {
            toolkit: true,
            modules: unsafe { modules_from(modules) }?,
        };
        let a = sugarbun::bundle_as(std::path::Path::new(entry), &opts, &mut |_| {})
            .map_err(|e| (e.exit_code(), e.to_string()))?;
        unsafe { *out = artifact_out(&a) };
        Ok(())
    })
}

/// Bundle one module given as a string, with no `node_modules`. `filename`
/// (`toolkit.ts`) picks TypeScript or JavaScript. `modules` may be NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_bundle_source(
    source: *const c_char,
    filename: *const c_char,
    toolkit: bool,
    modules: *const sugarbun_modules,
    out: *mut *mut sugarbun_artifact,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "out is NULL".into()));
        }
        unsafe { *out = ptr::null_mut() };
        let src = unsafe { str_arg(source) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let name = unsafe { str_arg(filename) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let opts = sugarbun::BundleOptions {
            toolkit,
            modules: unsafe { modules_from(modules) }?,
        };
        let a = sugarbun::bundle_source(src, name, &opts, &mut |_| {})
            .map_err(|e| (e.exit_code(), e.to_string()))?;
        unsafe { *out = artifact_out(&a) };
        Ok(())
    })
}

fn inspection_out(
    i: sugarbun::toolkit::Inspection,
    json_out: *mut *mut c_char,
) -> Result<(), (i32, String)> {
    let json = serde_json::to_string(&i).expect("an inspection serializes");
    unsafe { *json_out = cstring(&json) };
    if i.has_errors() {
        return Err((
            SUGARBUN_ERR_PREPARE,
            "the toolkit has errors; see the diagnostics".into(),
        ));
    }
    Ok(())
}

fn module_names(m: *const sugarbun_modules) -> Result<Vec<String>, (i32, String)> {
    Ok(unsafe { modules_from(m) }?
        .into_iter()
        .map(|(n, _)| n)
        .collect())
}

/// A toolkit's tools and diagnostics as JSON (`{"tools":[...],"diagnostics":[...]}`),
/// from a source file or a toolkit `.sugar`. Nothing runs. Only the names
/// in `modules` (may be NULL) are used. When the diagnostics include an
/// error the result is `SUGARBUN_ERR_PREPARE` and `*json_out` is still set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_inspect(
    path: *const c_char,
    modules: *const sugarbun_modules,
    json_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if json_out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "json_out is NULL".into()));
        }
        unsafe { *json_out = ptr::null_mut() };
        let path = unsafe { str_arg(path) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let names = module_names(modules)?;
        let i = sugarbun::toolkit::inspect_path(std::path::Path::new(path), &names)
            .map_err(|e| (e.exit_code(), e.to_string()))?;
        inspection_out(i, json_out)
    })
}

/// [`sugarbun_inspect`] on source text. `filename` picks TypeScript or
/// JavaScript by extension.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_inspect_source(
    source: *const c_char,
    filename: *const c_char,
    modules: *const sugarbun_modules,
    json_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if json_out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "json_out is NULL".into()));
        }
        unsafe { *json_out = ptr::null_mut() };
        let src = unsafe { str_arg(source) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let name = unsafe { str_arg(filename) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let names = module_names(modules)?;
        inspection_out(
            sugarbun::toolkit::inspect_source_with(src, name, &names),
            json_out,
        )
    })
}

fn parse_args(args_json: *const c_char) -> Result<serde_json::Value, (i32, String)> {
    if args_json.is_null() {
        return Ok(serde_json::Value::Null);
    }
    let a = unsafe { str_arg(args_json) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
    serde_json::from_str(a).map_err(|e| {
        (
            SUGARBUN_ERR_USAGE,
            format!("args_json is not valid JSON: {e}"),
        )
    })
}

/// Call one export of a toolkit (source or toolkit `.sugar`). `args_json`
/// is a JSON object of named arguments, or NULL. `grants` are the call's
/// only grants. `modules` (may be NULL) applies when `path` is source.
///
/// On Linux and macOS the call runs in a fresh sandboxed worker. On Android
/// it runs in-process, without the host globals the worker installs.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_run_export(
    path: *const c_char,
    export_name: *const c_char,
    grants: *const sugarbun_config,
    limits: *const sugarbun_limits,
    modules: *const sugarbun_modules,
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
        let export = unsafe { str_arg(export_name) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let g = unsafe { grants_from(grants) }?;
        let run = unsafe { limits_from(limits) }?;
        let mods = unsafe { modules_from(modules) }?;
        let args = parse_args(args_json)?;
        #[cfg(target_os = "android")]
        let value_json = sugarbun::embed::call_export(
            std::path::Path::new(path),
            export,
            &args,
            &g,
            &run.limits,
            &mods,
        )
        .map_err(|e| (e.exit_code(), e.to_string()))?;
        #[cfg(not(target_os = "android"))]
        let value_json = sugarbun::run_export(
            std::path::Path::new(path),
            export,
            &args,
            &g,
            &run.limits,
            &run.config(),
            &mods,
        )
        .map_err(|e| (e.exit_code(), e.to_string()))?
        .value_json;
        unsafe { *json_out = cstring(&value_json) };
        Ok(())
    })
}

/// How memory is capped on this host: `"cgroup"` (a delegated cgroup v2
/// tree, `SUGARBUN_CGROUP`), `"watchdog"` (no cgroup: the parent polls the
/// worker's memory and kills it past the cap), or `"jsc-heap"` (Android:
/// JavaScriptCore's `gcMaxHeapSize`). Static; do not free.
#[unsafe(no_mangle)]
pub extern "C" fn sugarbun_memory_limit() -> *const c_char {
    match sugarbun::supervisor::memory_limit() {
        sugarbun::supervisor::MemoryLimit::Cgroup => c"cgroup".as_ptr(),
        sugarbun::supervisor::MemoryLimit::Watchdog => c"watchdog".as_ptr(),
        sugarbun::supervisor::MemoryLimit::JscHeap => c"jsc-heap".as_ptr(),
    }
}

/// Heap-limit symbols exported by the JavaScriptCore this process loaded.
///
/// On Android this is `"none"` when `libjsc.so` does not export
/// `JSC::Options::gcMaxHeapSize`, `JSC::Options::forceRAMSize`,
/// `JSC::Options::maxHeapSize`, or `JSC::Options::maxHeapSizeAsRAMSizeMultiple`.
/// jsc-android 2026004.0.1 exports none of them. The library still sets
/// `JSC_gcMaxHeapSize`; that build records the value and does not enforce
/// it. On Linux and macOS the result is `"n/a"`. Static; do not free.
#[unsafe(no_mangle)]
pub extern "C" fn sugarbun_jsc_heap_symbols() -> *const c_char {
    #[cfg(target_os = "android")]
    {
        sugarbun::jsc_heap::symbols_c()
    }
    #[cfg(not(target_os = "android"))]
    {
        c"n/a".as_ptr()
    }
}

/// One warm worker process. Calls on one worker run one at a time; it is
/// safe to share between threads. Free with `sugarbun_worker_close`.
pub struct sugarbun_worker {
    inner: std::sync::Mutex<sugarbun::warm::WarmWorker>,
}

/// The answer to one host call. Pass it to `sugarbun_host_reply_send`
/// exactly once, from any thread, during or after the callback.
pub struct sugarbun_host_reply {
    reply: sugarbun::warm::HostReply,
}

/// The embedder's side of `sugarbun.hostCall(name, payload)` in the guest.
/// Called on the thread inside `sugarbun_worker_call` with the call's
/// `user` pointer; `name` and `payload_json` are valid only during the
/// callback. This is a synchronous dispatch hook: it MUST return promptly.
/// The supervisor cannot enforce its timeout while this borrowed callback
/// blocks. Copy inputs and enqueue owned work on a bounded application
/// executor, then answer with `sugarbun_host_reply_send` later. The application
/// owns the context lifetime; the library never detaches this callback or
/// its `user` pointer. Late replies are discarded; host effects are not undone.
pub type sugarbun_host_fn = Option<
    unsafe extern "C" fn(
        user: *mut std::ffi::c_void,
        name: *const c_char,
        payload_json: *const c_char,
        reply: *mut sugarbun_host_reply,
    ),
>;

/// Answer a host call and free `reply`. With `ok`, `text` is the result as
/// JSON (NULL means null); otherwise it is the error message the guest's
/// promise rejects with. Text that is not JSON answers with an error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_host_reply_send(
    reply: *mut sugarbun_host_reply,
    ok: bool,
    text: *const c_char,
) {
    if reply.is_null() {
        return;
    }
    let r = unsafe { Box::from_raw(reply) };
    let text = if text.is_null() {
        None
    } else {
        Some(
            unsafe { CStr::from_ptr(text) }
                .to_string_lossy()
                .into_owned(),
        )
    };
    let result = if ok {
        match text {
            None => Ok(serde_json::Value::Null),
            Some(t) => {
                serde_json::from_str(&t).map_err(|e| format!("the host's answer is not JSON: {e}"))
            }
        }
    } else {
        Err(text.unwrap_or_else(|| "the host call failed".into()))
    };
    r.reply.send(result);
}

struct CHost {
    f: unsafe extern "C" fn(
        *mut std::ffi::c_void,
        *const c_char,
        *const c_char,
        *mut sugarbun_host_reply,
    ),
    user: *mut std::ffi::c_void,
}

impl sugarbun::warm::HostHandler for CHost {
    fn call(&mut self, name: &str, payload: serde_json::Value, reply: sugarbun::warm::HostReply) {
        let name = CString::new(name.replace('\0', "\u{FFFD}")).unwrap();
        let payload = CString::new(payload.to_string()).unwrap();
        let r = Box::into_raw(Box::new(sugarbun_host_reply { reply }));
        unsafe { (self.f)(self.user, name.as_ptr(), payload.as_ptr(), r) };
    }
}

/// Start a warm worker with these limits (`timeout_ms` is ignored; each
/// call has its own). NULL on failure (see `sugarbun_last_error`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_spawn(
    limits: *const sugarbun_limits,
) -> *mut sugarbun_worker {
    let mut result = ptr::null_mut();
    guard(ptr::null_mut(), || {
        let run = unsafe { limits_from(limits) }?;
        let w = sugarbun::warm::WarmWorker::spawn(sugarbun::warm::WorkerOptions {
            limits: run.limits.clone(),
            worker_exe: Some(run.worker.clone()),
            max_stdout_bytes: run.max_stdout,
            max_stderr_bytes: run.max_stderr,
            stateful: false,
        })
        .map_err(|e| (e.exit_code(), e.to_string()))?;
        result = Box::into_raw(Box::new(sugarbun_worker {
            inner: std::sync::Mutex::new(w),
        }));
        Ok(())
    });
    result
}

fn worker_ref<'a>(w: *const sugarbun_worker) -> Result<&'a sugarbun_worker, (i32, String)> {
    if w.is_null() {
        return Err((SUGARBUN_ERR_INVALID, "worker is NULL".into()));
    }
    Ok(unsafe { &*w })
}

fn load_with(
    w: *mut sugarbun_worker,
    grants: *const sugarbun_config,
    hash_out: *mut *mut c_char,
    artifact: impl FnOnce() -> Result<sugarbun::BundleArtifact, sugarbun::Error>,
) -> Result<(), (i32, String)> {
    let w = worker_ref(w)?;
    if !hash_out.is_null() {
        unsafe { *hash_out = ptr::null_mut() };
    }
    let g = unsafe { grants_from(grants) }?;
    let a = artifact().map_err(|e| (e.exit_code(), e.to_string()))?;
    let mut inner = w.inner.lock().unwrap_or_else(|p| p.into_inner());
    inner
        .load(&a, &g)
        .map_err(|e| (e.exit_code(), e.to_string()))?;
    if !hash_out.is_null() {
        unsafe { *hash_out = cstring(&a.hash) };
    }
    Ok(())
}

/// Bind the worker to a toolkit: a source file (bundled as a toolkit with
/// `modules`, which may be NULL) or a toolkit `.sugar`. `grants` (NULL
/// grants nothing) are what every call gets unless it passes its own.
/// Loading the bound bundle again replaces those grants; another bundle is
/// `SUGARBUN_ERR_USAGE`. `*hash_out` (if not NULL) is the bundle hash.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_load(
    worker: *mut sugarbun_worker,
    path: *const c_char,
    grants: *const sugarbun_config,
    modules: *const sugarbun_modules,
    hash_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        let path = unsafe { str_arg(path) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let mods = unsafe { modules_from(modules) }?;
        load_with(worker, grants, hash_out, || {
            sugarbun::load_toolkit(std::path::Path::new(path), &mods, &mut |_| {})
        })
    })
}

/// [`sugarbun_worker_load`] from `.sugar` bytes in memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_load_sugar(
    worker: *mut sugarbun_worker,
    bytes: *const u8,
    len: usize,
    grants: *const sugarbun_config,
    hash_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if bytes.is_null() && len > 0 {
            return Err((SUGARBUN_ERR_INVALID, "bytes is NULL".into()));
        }
        let data: &[u8] = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(bytes, len) }
        };
        load_with(worker, grants, hash_out, || {
            sugarbun::artifact::parse_sugar(data, "bundle")
        })
    })
}

/// Call one export of the bound bundle in a fresh global context.
/// `args_json` is a JSON object of named arguments, or NULL. `grants` NULL
/// keeps the load-time grants; otherwise they are the call's whole grant
/// (a config with no hosts means no network). `host` (may be NULL) answers
/// the guest's `sugarbun.hostCall`, with `host_user` passed through. Past
/// `timeout_ms` (0 means 30 s) the worker is killed. `*stderr_out` (if not
/// NULL) receives the call's console output on success and on a guest
/// error. After a timeout, a crash, or the memory cap,
/// `sugarbun_worker_alive` is false.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_call(
    worker: *mut sugarbun_worker,
    export_name: *const c_char,
    args_json: *const c_char,
    grants: *const sugarbun_config,
    timeout_ms: u64,
    host: sugarbun_host_fn,
    host_user: *mut std::ffi::c_void,
    json_out: *mut *mut c_char,
    stderr_out: *mut *mut c_char,
    error_out: *mut *mut c_char,
) -> i32 {
    guard(error_out, || {
        if json_out.is_null() {
            return Err((SUGARBUN_ERR_INVALID, "json_out is NULL".into()));
        }
        unsafe { *json_out = ptr::null_mut() };
        if !stderr_out.is_null() {
            unsafe { *stderr_out = ptr::null_mut() };
        }
        let w = worker_ref(worker)?;
        let export = unsafe { str_arg(export_name) }.map_err(|e| (SUGARBUN_ERR_INVALID, e))?;
        let overrides = if grants.is_null() {
            sugarbun::permissions::GrantOverrides::default()
        } else {
            sugarbun::permissions::GrantOverrides::all(&unsafe { grants_from(grants) }?)
        };
        let args = parse_args(args_json)?;
        let timeout = Duration::from_millis(if timeout_ms == 0 { 30_000 } else { timeout_ms });
        let mut handler = host.map(|f| CHost { f, user: host_user });
        let mut inner = w.inner.lock().unwrap_or_else(|p| p.into_inner());
        let set_stderr = |b: &[u8]| {
            if !stderr_out.is_null() {
                unsafe { *stderr_out = cstring(&String::from_utf8_lossy(b)) };
            }
        };
        let result = inner.call(
            export,
            &args,
            &overrides,
            timeout,
            handler
                .as_mut()
                .map(|h| h as &mut dyn sugarbun::warm::HostHandler),
        );
        match result {
            Ok(out) => {
                set_stderr(&out.stderr);
                unsafe { *json_out = cstring(&out.value_json) };
                Ok(())
            }
            Err(e) => {
                set_stderr(&e.stderr);
                Err((e.error.exit_code(), e.error.to_string()))
            }
        }
    })
}

/// The worker's process id, or 0 for NULL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_pid(worker: *const sugarbun_worker) -> u32 {
    match worker_ref(worker) {
        Ok(w) => w.inner.lock().unwrap_or_else(|p| p.into_inner()).pid(),
        Err(_) => 0,
    }
}

/// False once the worker was killed or died; spawn a new one then.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_alive(worker: *const sugarbun_worker) -> bool {
    match worker_ref(worker) {
        Ok(w) => w.inner.lock().unwrap_or_else(|p| p.into_inner()).alive(),
        Err(_) => false,
    }
}

/// Close the channel, kill the worker's process group, reap it, and free
/// the handle. NULL is ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sugarbun_worker_close(worker: *mut sugarbun_worker) {
    if !worker.is_null() {
        let w = unsafe { Box::from_raw(worker) };
        let inner = w.inner.into_inner().unwrap_or_else(|p| p.into_inner());
        inner.close();
    }
}
