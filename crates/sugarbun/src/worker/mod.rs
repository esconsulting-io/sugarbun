//! The worker process: one context, one script, then exit. Or, as a warm
//! worker, one bundle and a brand-new context for every call.
//!
//! The supervisor re-execs the sugarbun binary with `--worker`, an empty
//! environment, and the channel on descriptor [`WORKER_FD`]. The worker has
//! no HTTP client. `fetch` writes a frame to the parent and the job pump
//! settles the promise when the response frame arrives.
//!
//! One thread reads the channel. When the parent's end closes (the
//! supervisor died or gave up on this worker) the worker exits at once, on
//! every platform, even if guest code is spinning on the main thread.
//!
//! Exit status: 0 with the JSON result on stdout, 1 for a guest failure with
//! the error on stderr, 70 for an internal failure, 71 when the parent went
//! away.

pub mod crypto;

use std::cell::{Cell, RefCell};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;

use crate::engine::{Context, HostResult, Throw, Value};
use crate::permissions::{ReadDenied, WriteTarget, check_read, check_write, check_write_entry};
use crate::protocol::{
    self, CallStatus, Init, MAX_IN_FLIGHT, Mode, ParentMsg, WORKER_FD, WorkerMsg,
};
use crate::supervisor::HeadTail;
use crypto::{CryptoError, Hash};

const PRELUDE: &str = include_str!("prelude.js");

/// web-streams-polyfill 4.3.0 (MIT, see web-streams-polyfill.LICENSE),
/// `dist/ponyfill.js` unmodified. The prelude loads it on first use.
const WEB_STREAMS: &str = include_str!("web-streams-polyfill.js");
const WEB_STREAMS_URL: &str = "sugarbun:web-streams";

pub const EXIT_OK: i32 = 0;
pub const EXIT_GUEST: i32 = 1;
pub const EXIT_INTERNAL: i32 = 70;
pub const EXIT_ORPHANED: i32 = 71;

/// Entry point for `sugarbun --worker`. Never returns.
pub fn main() -> ! {
    // SAFETY: the supervisor placed the channel on WORKER_FD before exec.
    let chan = unsafe { UnixStream::from_raw_fd(WORKER_FD) };
    let code = match worker(chan) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("sugarbun worker: {msg}");
            EXIT_INTERNAL
        }
    };
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    std::process::exit(code)
}

enum Outcome {
    Done(String),
    Failed {
        name: String,
        message: String,
        stack: String,
    },
}

struct State {
    chan: UnixStream,
    /// Shared by every call of a warm worker, so a late answer for an
    /// earlier call can never match a request of this one.
    next_id: Rc<Cell<u32>>,
    /// `fetch` ids waiting on the parent. An aborted id leaves this set, so a
    /// late answer for it is ignored.
    pending: HashSet<u32>,
    /// Aborted ids still counted in `pending` until the parent reports that
    /// its thread for them has finished, so abort churn cannot exceed the cap.
    aborted: HashSet<u32>,
    /// (due, sequence, timer id). Cancelled ids stay in the heap until they
    /// surface and are skipped.
    timers: BinaryHeap<Reverse<(Instant, u64, u32)>>,
    live_timers: HashSet<u32>,
    timer_seq: u64,
    outcome: Option<Outcome>,
    env: HashMap<String, Option<String>>,
    read_prefixes: Vec<PathBuf>,
    write_prefixes: Vec<PathBuf>,
    max_body: usize,
    /// Warm calls keep their console output here (capped) instead of
    /// writing it to the process's stderr.
    capture: Option<HeadTail>,
    /// The `pending` ids that are host calls rather than fetches.
    host_calls: HashSet<u32>,
}

/// One evaluation: what to run and under which grants.
struct Job<'a> {
    mode: Mode,
    code: &'a str,
    source_url: &'a str,
    args: Option<&'a str>,
    export: Option<&'a str>,
    env: &'a [(String, Option<String>)],
    read_prefixes: &'a [String],
    write_prefixes: &'a [String],
    max_body: usize,
    capture: Option<usize>,
}

type Inbox = mpsc::Receiver<(ParentMsg, Vec<u8>)>;

fn worker(mut chan: UnixStream) -> Result<i32, String> {
    let (init, _): (Init, Vec<u8>) = protocol::read_frame(&mut chan, usize::MAX)
        .map_err(|e| format!("reading the init frame: {e}"))?
        .ok_or("the supervisor closed the channel before sending the script")?;

    // The only reader of the channel from here on.
    let (tx, rx) = mpsc::channel::<(ParentMsg, Vec<u8>)>();
    let mut reader = chan.try_clone().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        loop {
            match protocol::read_frame(&mut reader, usize::MAX) {
                Ok(Some(msg)) => {
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
                // The parent is gone. Nobody is left to take a result.
                _ => unsafe { libc::_exit(EXIT_ORPHANED) },
            }
        }
    });
    let ids = Rc::new(Cell::new(1u32));
    if init.mode == Mode::Warm {
        return warm(chan, &rx, &ids);
    }
    let job = Job {
        mode: init.mode,
        code: &init.code,
        source_url: &init.source_url,
        args: init.args.as_deref(),
        export: init.export.as_deref(),
        env: &init.env,
        read_prefixes: &init.read_prefixes,
        write_prefixes: &init.write_prefixes,
        max_body: init.max_body,
        capture: None,
    };
    let (outcome, _) = evaluate(&chan, &job, &rx, &ids)?;
    match outcome {
        Some(Outcome::Done(json)) => {
            let mut out = std::io::stdout().lock();
            out.write_all(json.as_bytes()).map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            Ok(EXIT_OK)
        }
        Some(Outcome::Failed {
            name,
            message,
            stack,
        }) => {
            let mapper = init
                .source_map
                .as_deref()
                .and_then(|m| sourcemap::SourceMap::from_slice(m.as_bytes()).ok());
            eprint!(
                "{}",
                format_error(&name, &message, &stack, &init.source_url, mapper.as_ref())
            );
            Ok(EXIT_GUEST)
        }
        None => Err("the job queue went idle without a result".into()),
    }
}

/// Run one job in a brand-new global context, which is dropped before this
/// returns. Returns the outcome and the captured stderr.
fn evaluate(
    chan: &UnixStream,
    job: &Job<'_>,
    rx: &Inbox,
    ids: &Rc<Cell<u32>>,
) -> Result<(Option<Outcome>, Vec<u8>), String> {
    let state = Rc::new(RefCell::new(State {
        chan: chan.try_clone().map_err(|e| e.to_string())?,
        next_id: ids.clone(),
        pending: HashSet::new(),
        aborted: HashSet::new(),
        timers: BinaryHeap::new(),
        live_timers: HashSet::new(),
        timer_seq: 0,
        outcome: None,
        env: job.env.iter().cloned().collect(),
        read_prefixes: job.read_prefixes.iter().map(PathBuf::from).collect(),
        write_prefixes: job.write_prefixes.iter().map(PathBuf::from).collect(),
        max_body: job.max_body,
        capture: job.capture.map(|cap| HeadTail::new(cap.max(2))),
        host_calls: HashSet::new(),
    }));

    {
        let ctx = Context::new()?;
        let host = ctx
            .eval("({})", "sugarbun:host")
            .map_err(|e| e.to_string())?;
        install_host(&ctx, &host, &state);
        let prelude = ctx
            .eval(PRELUDE, "sugarbun:prelude")
            .map_err(|e| format!("prelude: {e}"))?;
        let api = prelude.call(&[host]).map_err(|e| format!("prelude: {e}"))?;

        match job.mode {
            Mode::Module | Mode::Warm => match ctx.eval(job.code, job.source_url) {
                Ok(_) => {
                    let args = match job.args {
                        Some(a) => ctx.string(a),
                        None => ctx.undefined(),
                    };
                    let export = match job.export {
                        Some(e) => ctx.string(e),
                        None => ctx.undefined(),
                    };
                    api.get("start")
                        .call(&[args, export])
                        .map_err(|e| format!("start: {e}"))?;
                }
                Err(e) => fail_from_js_error(&state, e, job.source_url),
            },
            Mode::Eval => match ctx.eval(job.code, job.source_url) {
                Ok(v) => {
                    api.get("finishEval")
                        .call(&[v])
                        .map_err(|e| format!("finishEval: {e}"))?;
                }
                Err(e) => fail_from_js_error(&state, e, job.source_url),
            },
        }

        pump(&ctx, &api, &state, rx, job.source_url);
    }

    let mut s = state.borrow_mut();
    let outcome = s.outcome.take();
    let captured = s.capture.take().map(HeadTail::finish).unwrap_or_default();
    Ok((outcome, captured))
}

struct Bundle {
    hash: String,
    code: String,
    source_url: String,
    source_map: Option<String>,
}

/// The warm loop: bind to one bundle, then answer calls until the parent
/// closes the channel (the reader thread exits the process then).
fn warm(mut chan: UnixStream, rx: &Inbox, ids: &Rc<Cell<u32>>) -> Result<i32, String> {
    let mut bundle: Option<Bundle> = None;
    loop {
        let Ok((msg, body)) = rx.recv() else {
            return Ok(EXIT_ORPHANED);
        };
        match msg {
            ParentMsg::Load {
                hash,
                source_url,
                source_map,
            } => {
                let error = match &bundle {
                    Some(b) if b.hash != hash => Some(format!(
                        "this worker is bound to bundle {}; it cannot load {hash}",
                        b.hash
                    )),
                    Some(_) => None,
                    None => {
                        let code = String::from_utf8(body)
                            .map_err(|_| "the bundle is not UTF-8".to_string())?;
                        bundle = Some(Bundle {
                            hash: hash.clone(),
                            code,
                            source_url,
                            source_map,
                        });
                        None
                    }
                };
                protocol::write_frame(&mut chan, &WorkerMsg::Loaded { hash, error }, &[])
                    .map_err(|e| e.to_string())?;
            }
            ParentMsg::Call {
                call,
                export,
                args,
                env,
                read_prefixes,
                write_prefixes,
                max_body,
                max_stdout,
                max_stderr,
            } => {
                let (status, value, stderr) = match &bundle {
                    None => (
                        CallStatus::Internal,
                        b"no bundle is loaded".to_vec(),
                        vec![],
                    ),
                    Some(b) => {
                        let job = Job {
                            mode: Mode::Warm,
                            code: &b.code,
                            source_url: &b.source_url,
                            args: Some(&args),
                            export: Some(&export),
                            env: &env,
                            read_prefixes: &read_prefixes,
                            write_prefixes: &write_prefixes,
                            max_body,
                            capture: Some(max_stderr),
                        };
                        let (outcome, stderr) = evaluate(&chan, &job, rx, ids)?;
                        match outcome {
                            Some(Outcome::Done(json)) if json.len() > max_stdout => {
                                (CallStatus::Over, vec![], stderr)
                            }
                            Some(Outcome::Done(json)) => {
                                (CallStatus::Ok, json.into_bytes(), stderr)
                            }
                            Some(Outcome::Failed {
                                name,
                                message,
                                stack,
                            }) => {
                                let mapper = b.source_map.as_deref().and_then(|m| {
                                    sourcemap::SourceMap::from_slice(m.as_bytes()).ok()
                                });
                                let text = format_error(
                                    &name,
                                    &message,
                                    &stack,
                                    &b.source_url,
                                    mapper.as_ref(),
                                );
                                (CallStatus::Guest, text.into_bytes(), stderr)
                            }
                            None => (
                                CallStatus::Internal,
                                b"the job queue went idle without a result".to_vec(),
                                stderr,
                            ),
                        }
                    }
                };
                let msg = WorkerMsg::Result {
                    call,
                    status,
                    value_len: value.len(),
                };
                let mut frame = value;
                frame.extend_from_slice(&stderr);
                protocol::write_frame(&mut chan, &msg, &frame).map_err(|e| e.to_string())?;
            }
            // A late answer to a request of an earlier call.
            ParentMsg::Response { .. }
            | ParentMsg::Error { .. }
            | ParentMsg::Aborted { .. }
            | ParentMsg::HostResult { .. } => {}
        }
    }
}

fn fail_from_js_error(state: &Rc<RefCell<State>>, e: crate::engine::JsError, source_url: &str) {
    let stack = if e.stack.trim().is_empty() && e.line > 0 {
        format!("@{source_url}:{}:{}", e.line, e.column)
    } else {
        e.stack
    };
    let mut s = state.borrow_mut();
    if s.outcome.is_some() {
        return;
    }
    s.outcome = Some(Outcome::Failed {
        name: if e.name.is_empty() {
            "Error".into()
        } else {
            e.name
        },
        message: e.message,
        stack,
    });
}

/// Free the slot for a finished request. True when the guest still waits on
/// it (not unknown, not already rejected by an abort).
fn release(state: &Rc<RefCell<State>>, id: u32) -> bool {
    let mut s = state.borrow_mut();
    let was_pending = s.pending.remove(&id);
    let was_aborted = s.aborted.remove(&id);
    was_pending && !was_aborted
}

/// The earliest live timer that is due by `now`, removed from the heap.
fn pop_due_timer(state: &Rc<RefCell<State>>, now: Instant) -> Option<u32> {
    let mut s = state.borrow_mut();
    while let Some(Reverse((due, _, id))) = s.timers.peek().copied() {
        if !s.live_timers.contains(&id) {
            s.timers.pop();
            continue;
        }
        if due > now {
            return None;
        }
        s.timers.pop();
        s.live_timers.remove(&id);
        return Some(id);
    }
    None
}

fn next_timer(state: &Rc<RefCell<State>>) -> Option<Instant> {
    let s = state.borrow();
    s.timers
        .iter()
        .filter(|Reverse((_, _, id))| s.live_timers.contains(id))
        .map(|Reverse((due, _, _))| *due)
        .min()
}

/// Pump the job queue. Microtasks drain after every call into the engine,
/// so what is left to wait for is due timers and `fetch` answers from the
/// parent. With neither pending and no result, the result promise can
/// never settle. Timers are bounded by the run deadline: the parent kills
/// the worker when it passes.
fn pump(
    ctx: &Context,
    api: &Value<'_>,
    state: &Rc<RefCell<State>>,
    rx: &mpsc::Receiver<(ParentMsg, Vec<u8>)>,
    source_url: &str,
) {
    loop {
        if state.borrow().outcome.is_some() {
            return;
        }
        if let Some(id) = pop_due_timer(state, Instant::now()) {
            if let Err(e) = api.get("fireTimer").call(&[ctx.number(id as f64)]) {
                fail_from_js_error(state, e, source_url);
            }
            continue;
        }
        let next = next_timer(state);
        if next.is_none() && state.borrow().pending.is_empty() {
            state.borrow_mut().outcome = Some(Outcome::Failed {
                name: "Error".into(),
                message: "the tool's promise never settled (nothing left to wait for)".into(),
                stack: String::new(),
            });
            return;
        }
        let msg = match next {
            Some(due) => match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            },
            None => match rx.recv() {
                Ok(m) => m,
                Err(_) => return,
            },
        };
        let settle = api.get("settleFetch");
        let result = match msg {
            (
                ParentMsg::Response {
                    id,
                    status,
                    status_text,
                    url,
                    redirected,
                    headers,
                },
                body,
            ) => {
                if !release(state, id) {
                    continue;
                }
                let meta = serde_json::json!({
                    "status": status, "status_text": status_text, "url": url,
                    "redirected": redirected, "headers": headers,
                });
                let body = match ctx.bytes(&body) {
                    Ok(b) => b,
                    Err(e) => {
                        fail_from_js_error(state, e, source_url);
                        continue;
                    }
                };
                settle.call(&[
                    ctx.number(id as f64),
                    ctx.boolean(true),
                    ctx.string(&meta.to_string()),
                    body,
                    ctx.undefined(),
                ])
            }
            (ParentMsg::Aborted { id }, _) => {
                release(state, id);
                continue;
            }
            (ParentMsg::HostResult { id, ok }, body) => {
                if !release(state, id) {
                    continue;
                }
                state.borrow_mut().host_calls.remove(&id);
                let text = String::from_utf8_lossy(&body).into_owned();
                api.get("settleHost").call(&[
                    ctx.number(id as f64),
                    ctx.boolean(ok),
                    ctx.string(&text),
                ])
            }
            (ParentMsg::Load { .. } | ParentMsg::Call { .. }, _) => {
                eprintln!("sugarbun worker: the parent sent a warm frame during a call");
                unsafe { libc::_exit(EXIT_INTERNAL) }
            }
            (ParentMsg::Error { id, message }, _) => {
                if !release(state, id) {
                    continue;
                }
                settle.call(&[
                    ctx.number(id as f64),
                    ctx.boolean(false),
                    ctx.undefined(),
                    ctx.null(),
                    ctx.string(&message),
                ])
            }
        };
        if let Err(e) = result {
            fail_from_js_error(state, e, source_url);
        }
    }
}

/// `name: message` plus the stack, with bundle positions mapped back to
/// the original sources when a source map is available.
pub fn format_error(
    name: &str,
    message: &str,
    stack: &str,
    source_url: &str,
    map: Option<&sourcemap::SourceMap>,
) -> String {
    let mut out = if name == "Uncaught" {
        format!("error: Uncaught {message}\n")
    } else {
        format!("error: {name}: {message}\n")
    };
    for line in stack.lines() {
        let line = line.trim();
        if line.is_empty() || line.contains("sugarbun:prelude") || line.contains(WEB_STREAMS_URL) {
            continue;
        }
        let (func, loc) = match line.rsplit_once('@') {
            Some((f, l)) => (f, l),
            None => ("", line),
        };
        let mapped = map_location(loc, source_url, map).unwrap_or_else(|| loc.to_string());
        if mapped == "[native code]" {
            continue;
        }
        if func.is_empty() || func == "global code" || func == "module code" {
            out.push_str(&format!("    at {mapped}\n"));
        } else {
            out.push_str(&format!("    at {func} ({mapped})\n"));
        }
    }
    out
}

fn map_location(loc: &str, source_url: &str, map: Option<&sourcemap::SourceMap>) -> Option<String> {
    let rest = loc.strip_prefix(source_url)?.strip_prefix(':')?;
    let (line, col) = rest.split_once(':')?;
    let line: u32 = line.parse().ok()?;
    let col: u32 = col.parse().ok()?;
    let map = map?;
    let tok = map.lookup_token(line.saturating_sub(1), col.saturating_sub(1))?;
    let src = tok.get_source()?;
    Some(format!(
        "{}:{}:{}",
        src,
        tok.get_src_line() + 1,
        tok.get_src_col() + 1
    ))
}

fn arg<'a, 'c>(args: &'a [Value<'c>], i: usize) -> Option<&'a Value<'c>> {
    args.get(i).filter(|v| !v.is_undefined())
}

fn str_arg(args: &[Value<'_>], i: usize, what: &str) -> Result<String, Throw> {
    match arg(args, i) {
        Some(v) if v.is_string() => Ok(v.to_string_lossy()),
        _ => Err(Throw::type_error(format!("{what} must be a string"))),
    }
}

fn bytes_arg(args: &[Value<'_>], i: usize, what: &str) -> Result<Vec<u8>, Throw> {
    arg(args, i)
        .and_then(|v| v.uint8_bytes())
        .ok_or_else(|| Throw::type_error(format!("{what} must be a Uint8Array")))
}

fn hash_arg(args: &[Value<'_>], i: usize) -> Result<Hash, Throw> {
    Hash::parse(&str_arg(args, i, "hash")?).map_err(crypto_throw)
}

fn crypto_throw(e: CryptoError) -> Throw {
    match e {
        CryptoError::NotSupported(m) => Throw::named("NotSupportedError", m),
        CryptoError::Operation(m) => Throw::named("OperationError", m),
        CryptoError::Data(m) => Throw::named("DataError", m),
    }
}

fn bytes_out<'c>(ctx: &'c Context, b: &[u8]) -> HostResult<'c> {
    ctx.bytes(b).map_err(|e| Throw::error(e.to_string()))
}

fn read_denied(d: ReadDenied) -> Throw {
    match d {
        ReadDenied::Denied(p) => Throw::named(
            "PermissionDenied",
            format!("read access to {p:?} denied; grant a prefix with --allow-read"),
        ),
        ReadDenied::NotFound(p) => Throw::named("NotFound", format!("no such file: {p:?}")),
    }
}

fn write_denied(d: ReadDenied) -> Throw {
    match d {
        ReadDenied::Denied(p) => Throw::named(
            "PermissionDenied",
            format!("write access to {p:?} denied; grant a prefix with --allow-write"),
        ),
        ReadDenied::NotFound(p) => Throw::named("NotFound", format!("invalid path: {p:?}")),
    }
}

/// An I/O error as a Deno-style named error.
fn io_throw(path: &str, e: std::io::Error) -> Throw {
    use std::io::ErrorKind as K;
    let name = match e.kind() {
        K::NotFound => "NotFound",
        K::PermissionDenied => "PermissionDenied",
        K::AlreadyExists => "AlreadyExists",
        K::IsADirectory => "IsADirectory",
        K::NotADirectory => "NotADirectory",
        K::DirectoryNotEmpty => "DirectoryNotEmpty",
        K::InvalidInput | K::InvalidFilename => "InvalidData",
        _ => match e.raw_os_error() {
            Some(libc::ELOOP) => "PermissionDenied",
            _ => "Error",
        },
    };
    Throw::named(name, format!("{path:?}: {e}"))
}

fn time_ms(t: std::io::Result<std::time::SystemTime>) -> serde_json::Value {
    t.ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| serde_json::json!(d.as_millis() as f64))
        .unwrap_or(serde_json::Value::Null)
}

/// The filesystem host functions. Reads, listings, and `stat` need
/// `--allow-read`; creating, writing, and removing need `--allow-write`.
/// Every call is synchronous here; the prelude wraps them in promises.
fn install_fs(ctx: &Context, host: &Value<'_>, state: &Rc<RefCell<State>>) {
    let st = state.clone();
    let readable = Rc::new(move |path: &str| -> Result<PathBuf, Throw> {
        let prefixes = st.borrow().read_prefixes.clone();
        check_read(path, &prefixes).map_err(read_denied)
    });
    let st = state.clone();
    let writable = Rc::new(
        move |path: &str, entry: bool| -> Result<WriteTarget, Throw> {
            let prefixes = st.borrow().write_prefixes.clone();
            if entry {
                check_write_entry(path, &prefixes)
            } else {
                check_write(path, &prefixes)
            }
            .map_err(write_denied)
        },
    );

    let ok = readable.clone();
    let read = Rc::new(move |args: &[Value<'_>]| -> Result<Vec<u8>, Throw> {
        let path = str_arg(args, 0, "path")?;
        let canon = ok(&path)?;
        let mut f = std::fs::File::open(&canon)
            .map_err(|e| Throw::named("NotFound", format!("{path:?}: {e}")))?;
        if f.metadata().map(|m| m.is_dir()).unwrap_or(false) {
            return Err(Throw::type_error(format!("{path:?} is a directory")));
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)
            .map_err(|e| Throw::error(format!("{path:?}: {e}")))?;
        Ok(buf)
    });
    let r = read.clone();
    ctx.set_function(host, "readText", move |ctx, args| {
        let bytes = r(args)?;
        let s = String::from_utf8(bytes)
            .map_err(|_| Throw::type_error("file is not valid UTF-8; use readFile"))?;
        Ok(ctx.string(&s))
    });
    let r = read.clone();
    ctx.set_function(host, "readBytes", move |ctx, args| {
        bytes_out(ctx, &r(args)?)
    });

    // [{name, isFile, isDirectory, isSymlink}] as JSON, sorted by name.
    // Symlinks are reported, not followed: reading through one still has
    // to pass the read check on its target.
    let ok = readable.clone();
    ctx.set_function(host, "readDir", move |ctx, args| {
        let path = str_arg(args, 0, "path")?;
        let canon = ok(&path)?;
        let mut out = Vec::new();
        for entry in std::fs::read_dir(&canon).map_err(|e| io_throw(&path, e))? {
            let entry = entry.map_err(|e| io_throw(&path, e))?;
            let ft = entry.file_type().map_err(|e| io_throw(&path, e))?;
            out.push(serde_json::json!({
                "name": entry.file_name().to_string_lossy(),
                "isFile": ft.is_file(),
                "isDirectory": ft.is_dir(),
                "isSymlink": ft.is_symlink(),
            }));
        }
        out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        Ok(ctx.string(&serde_json::Value::Array(out).to_string()))
    });

    // stat follows symlinks, and the target must be readable.
    let ok = readable.clone();
    ctx.set_function(host, "stat", move |ctx, args| {
        let path = str_arg(args, 0, "path")?;
        let canon = ok(&path)?;
        let m = std::fs::metadata(&canon).map_err(|e| io_throw(&path, e))?;
        let v = serde_json::json!({
            "isFile": m.is_file(),
            "isDirectory": m.is_dir(),
            "isSymlink": false,
            "size": m.len() as f64,
            "mtime": time_ms(m.modified()),
            "atime": time_ms(m.accessed()),
            "birthtime": time_ms(m.created()),
        });
        Ok(ctx.string(&v.to_string()))
    });

    // writeBytes(path, data, append, create, createNew)
    let ok = writable.clone();
    ctx.set_function(host, "writeBytes", move |ctx, args| {
        use std::os::unix::fs::OpenOptionsExt;
        let path = str_arg(args, 0, "path")?;
        let data = bytes_arg(args, 1, "data")?;
        let flag = |i| arg(args, i).map(|v| v.to_bool());
        let append = flag(2).unwrap_or(false);
        let create = flag(3).unwrap_or(true);
        let create_new = flag(4).unwrap_or(false);
        let t = ok(&path, false)?;
        if t.missing > 1 || (t.missing == 1 && !create && !create_new) {
            return Err(Throw::named(
                "NotFound",
                format!("{path:?}: no such file or directory"),
            ));
        }
        let mut o = std::fs::OpenOptions::new();
        o.write(true)
            .append(append)
            .truncate(!append)
            .create(create)
            .create_new(create_new)
            // `t.path` is already resolved; a symlink swapped in since is refused.
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o666);
        let mut f = o.open(&t.path).map_err(|e| io_throw(&path, e))?;
        f.write_all(&data).map_err(|e| io_throw(&path, e))?;
        Ok(ctx.undefined())
    });

    // mkdir(path, recursive)
    let ok = writable.clone();
    ctx.set_function(host, "mkdir", move |ctx, args| {
        let path = str_arg(args, 0, "path")?;
        let recursive = arg(args, 1).map(|v| v.to_bool()).unwrap_or(false);
        let t = ok(&path, false)?;
        match t.missing {
            0 if recursive && t.path.is_dir() => {}
            0 => {
                return Err(Throw::named(
                    "AlreadyExists",
                    format!("{path:?}: file exists"),
                ));
            }
            1 => std::fs::create_dir(&t.path).map_err(|e| io_throw(&path, e))?,
            _ if recursive => std::fs::create_dir_all(&t.path).map_err(|e| io_throw(&path, e))?,
            _ => {
                return Err(Throw::named(
                    "NotFound",
                    format!("{path:?}: no such file or directory; pass {{ recursive: true }}"),
                ));
            }
        }
        Ok(ctx.undefined())
    });

    // remove(path, recursive). A symlink is removed, not its target. A
    // granted directory itself cannot be removed.
    let ok = writable.clone();
    ctx.set_function(host, "remove", move |ctx, args| {
        let path = str_arg(args, 0, "path")?;
        let recursive = arg(args, 1).map(|v| v.to_bool()).unwrap_or(false);
        let t = ok(&path, true)?;
        if t.missing > 0 {
            return Err(Throw::named(
                "NotFound",
                format!("{path:?}: no such file or directory"),
            ));
        }
        if t.is_prefix {
            return Err(Throw::named(
                "PermissionDenied",
                format!("{path:?} is a granted --allow-write directory and cannot be removed"),
            ));
        }
        let m = std::fs::symlink_metadata(&t.path).map_err(|e| io_throw(&path, e))?;
        let r = if !m.is_dir() {
            std::fs::remove_file(&t.path)
        } else if recursive {
            // Does not follow symlinks inside the tree.
            std::fs::remove_dir_all(&t.path)
        } else {
            std::fs::remove_dir(&t.path)
        };
        r.map_err(|e| io_throw(&path, e))?;
        Ok(ctx.undefined())
    });
}

fn install_host(ctx: &Context, host: &Value<'_>, state: &Rc<RefCell<State>>) {
    let st = state.clone();
    ctx.set_function(host, "stderr", move |ctx, args| {
        let s = args
            .first()
            .map(|v| v.to_string_lossy())
            .unwrap_or_default();
        if let Some(c) = st.borrow_mut().capture.as_mut() {
            c.push(s.as_bytes());
            return Ok(ctx.undefined());
        }
        let mut e = std::io::stderr().lock();
        let _ = e.write_all(s.as_bytes());
        let _ = e.flush();
        Ok(ctx.undefined())
    });

    let st = state.clone();
    ctx.set_function(host, "envGet", move |ctx, args| {
        let name = str_arg(args, 0, "name")?;
        Ok(match st.borrow().env.get(&name) {
            Some(Some(v)) => ctx.string(v),
            _ => ctx.null(),
        })
    });

    install_fs(ctx, host, state);

    ctx.set_function(host, "randomBytes", |ctx, args| {
        let n = arg(args, 0).map(|v| v.to_number()).unwrap_or(-1.0);
        if !(0.0..=65536.0).contains(&n) || n.fract() != 0.0 {
            return Err(Throw::named(
                "QuotaExceededError",
                "randomBytes is capped at 65536 bytes",
            ));
        }
        bytes_out(ctx, &crypto::random_bytes(n as usize))
    });
    ctx.set_function(host, "randomUUID", |ctx, _| {
        Ok(ctx.string(&crypto::random_uuid()))
    });

    ctx.set_function(host, "utf8Encode", |ctx, args| {
        let s = arg(args, 0)
            .map(|v| v.to_string_lossy())
            .unwrap_or_default();
        bytes_out(ctx, s.as_bytes())
    });
    ctx.set_function(host, "utf8Decode", |ctx, args| {
        let b = bytes_arg(args, 0, "input")?;
        let fatal = arg(args, 1).map(|v| v.to_bool()).unwrap_or(false);
        let s = if fatal {
            String::from_utf8(b)
                .map_err(|_| Throw::type_error("The encoded data was not valid utf-8"))?
        } else {
            String::from_utf8_lossy(&b).into_owned()
        };
        Ok(ctx.string(&s))
    });

    ctx.set_function(host, "b64encode", |ctx, args| {
        let b = bytes_arg(args, 0, "data")?;
        let url = arg(args, 1).map(|v| v.to_bool()).unwrap_or(false);
        let s = if url {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
        } else {
            base64::engine::general_purpose::STANDARD.encode(b)
        };
        Ok(ctx.string(&s))
    });
    ctx.set_function(host, "b64decode", |ctx, args| {
        let s = str_arg(args, 0, "data")?;
        let url = arg(args, 1).map(|v| v.to_bool()).unwrap_or(false);
        let r = if url {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s.trim_end_matches('='))
        } else {
            base64::engine::general_purpose::STANDARD.decode(s)
        };
        bytes_out(
            ctx,
            &r.map_err(|e| Throw::named("DataError", format!("invalid base64: {e}")))?,
        )
    });

    ctx.set_function(host, "urlParse", |ctx, args| {
        let input = str_arg(args, 0, "url")?;
        let parsed = match arg(args, 1) {
            Some(b) => url::Url::parse(&b.to_string_lossy()).and_then(|base| base.join(&input)),
            None => url::Url::parse(&input),
        }
        .map_err(|e| Throw::type_error(format!("Invalid URL {input:?}: {e}")))?;
        Ok(ctx.string(&url_components(&parsed)))
    });
    ctx.set_function(host, "urlSet", |ctx, args| {
        let href = str_arg(args, 0, "href")?;
        let comp = str_arg(args, 1, "component")?;
        let value = str_arg(args, 2, "value")?;
        let mut u = url::Url::parse(&href).map_err(|e| Throw::type_error(e.to_string()))?;
        let _ = match comp.as_str() {
            "protocol" => u.set_scheme(value.trim_end_matches(':')).map_err(|_| ()),
            "username" => u.set_username(&value),
            "password" => u.set_password(if value.is_empty() { None } else { Some(&value) }),
            "host" => {
                let (h, p) = match value.rsplit_once(':') {
                    Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => {
                        (h.to_string(), p.parse::<u16>().ok())
                    }
                    _ => (value.clone(), u.port()),
                };
                u.set_host(Some(&h))
                    .map_err(|_| ())
                    .and_then(|_| u.set_port(p))
            }
            "hostname" => u.set_host(Some(&value)).map_err(|_| ()),
            "port" => u.set_port(if value.is_empty() {
                None
            } else {
                value.parse().ok()
            }),
            "pathname" => {
                u.set_path(&value);
                Ok(())
            }
            "search" => {
                let v = value.strip_prefix('?').unwrap_or(&value);
                u.set_query(if v.is_empty() { None } else { Some(v) });
                Ok(())
            }
            "hash" => {
                let v = value.strip_prefix('#').unwrap_or(&value);
                u.set_fragment(if v.is_empty() { None } else { Some(v) });
                Ok(())
            }
            other => return Err(Throw::type_error(format!("unknown URL component {other}"))),
        };
        Ok(ctx.string(&url_components(&u)))
    });

    ctx.set_function(host, "digest", |ctx, args| {
        let h = hash_arg(args, 0)?;
        bytes_out(ctx, &crypto::digest(h, &bytes_arg(args, 1, "data")?))
    });
    ctx.set_function(host, "hashBlockLen", |ctx, args| {
        Ok(ctx.number(hash_arg(args, 0)?.block_len() as f64))
    });
    ctx.set_function(host, "hmacSign", |ctx, args| {
        let h = hash_arg(args, 0)?;
        let out = crypto::hmac_sign(h, &bytes_arg(args, 1, "key")?, &bytes_arg(args, 2, "data")?)
            .map_err(crypto_throw)?;
        bytes_out(ctx, &out)
    });
    ctx.set_function(host, "hmacVerify", |ctx, args| {
        let h = hash_arg(args, 0)?;
        let ok = crypto::hmac_verify(
            h,
            &bytes_arg(args, 1, "key")?,
            &bytes_arg(args, 2, "signature")?,
            &bytes_arg(args, 3, "data")?,
        )
        .map_err(crypto_throw)?;
        Ok(ctx.boolean(ok))
    });
    ctx.set_function(host, "aesGcm", |ctx, args| {
        let enc = arg(args, 0).map(|v| v.to_bool()).unwrap_or(false);
        let tag = arg(args, 5).map(|v| v.to_number()).unwrap_or(128.0) as u32;
        let out = crypto::aes_gcm(
            enc,
            &bytes_arg(args, 1, "key")?,
            &bytes_arg(args, 2, "iv")?,
            &bytes_arg(args, 3, "data")?,
            &bytes_arg(args, 4, "additionalData")?,
            tag,
        )
        .map_err(crypto_throw)?;
        bytes_out(ctx, &out)
    });
    ctx.set_function(host, "ecdsaGenerate", |ctx, _| {
        let (sk, pk) = crypto::ecdsa_generate();
        bytes_out(ctx, &[sk, pk].concat())
    });
    ctx.set_function(host, "ecPublic", |ctx, args| {
        bytes_out(
            ctx,
            &crypto::ecdsa_public(&bytes_arg(args, 0, "key")?).map_err(crypto_throw)?,
        )
    });
    ctx.set_function(host, "ecNormalizePublic", |ctx, args| {
        let b = bytes_arg(args, 0, "key")?;
        let spki = crypto::ec_public_to_spki(&b).map_err(crypto_throw)?;
        bytes_out(
            ctx,
            &crypto::ec_public_from_spki(&spki).map_err(crypto_throw)?,
        )
    });
    ctx.set_function(host, "ecToDer", |ctx, args| {
        let kind = str_arg(args, 0, "format")?;
        let b = bytes_arg(args, 1, "key")?;
        let out = if kind == "spki" {
            crypto::ec_public_to_spki(&b)
        } else {
            crypto::ec_private_to_pkcs8(&b)
        };
        bytes_out(ctx, &out.map_err(crypto_throw)?)
    });
    ctx.set_function(host, "ecFromDer", |ctx, args| {
        let kind = str_arg(args, 0, "format")?;
        let b = bytes_arg(args, 1, "key")?;
        let out = if kind == "spki" {
            crypto::ec_public_from_spki(&b)
        } else {
            crypto::ec_private_from_pkcs8(&b)
        };
        bytes_out(ctx, &out.map_err(crypto_throw)?)
    });
    ctx.set_function(host, "ecdsaSign", |ctx, args| {
        let h = hash_arg(args, 0)?;
        bytes_out(
            ctx,
            &crypto::ecdsa_sign(h, &bytes_arg(args, 1, "key")?, &bytes_arg(args, 2, "data")?)
                .map_err(crypto_throw)?,
        )
    });
    ctx.set_function(host, "ecdsaVerify", |ctx, args| {
        let h = hash_arg(args, 0)?;
        let ok = crypto::ecdsa_verify(
            h,
            &bytes_arg(args, 1, "key")?,
            &bytes_arg(args, 2, "signature")?,
            &bytes_arg(args, 3, "data")?,
        )
        .map_err(crypto_throw)?;
        Ok(ctx.boolean(ok))
    });

    let st = state.clone();
    ctx.set_function(host, "fetchSend", move |ctx, args| {
        #[derive(serde::Deserialize)]
        struct Meta {
            method: String,
            url: String,
            headers: Vec<(String, String)>,
        }
        let meta: Meta = serde_json::from_str(&str_arg(args, 0, "request")?)
            .map_err(|e| Throw::type_error(format!("bad request: {e}")))?;
        let body = bytes_arg(args, 1, "body")?;
        let mut s = st.borrow_mut();
        if body.len() > s.max_body {
            return Err(Throw::type_error(format!(
                "request body is {} bytes; the cap is {} (--max-body-mb)",
                body.len(),
                s.max_body
            )));
        }
        if s.pending.len() >= MAX_IN_FLIGHT {
            return Err(Throw::type_error(format!(
                "at most {MAX_IN_FLIGHT} fetch calls may be in flight"
            )));
        }
        let id = s.next_id.get();
        s.next_id.set(id.wrapping_add(1).max(1));
        let msg = WorkerMsg::Fetch {
            id,
            method: meta.method,
            url: meta.url,
            headers: meta.headers,
        };
        protocol::write_frame(&mut s.chan, &msg, &body).map_err(|e| {
            Throw::type_error(format!("the fetch channel to the parent failed: {e}"))
        })?;
        s.pending.insert(id);
        Ok(ctx.number(id as f64))
    });

    let st = state.clone();
    ctx.set_function(host, "hostSend", move |ctx, args| {
        let name = str_arg(args, 0, "name")?;
        let payload = str_arg(args, 1, "payload")?;
        if name.is_empty() || name.len() > protocol::MAX_HOST_CALL_NAME {
            return Err(Throw::type_error(format!(
                "a host call name must be 1 to {} bytes",
                protocol::MAX_HOST_CALL_NAME
            )));
        }
        let mut s = st.borrow_mut();
        if payload.len() > s.max_body {
            return Err(Throw::type_error(format!(
                "the host call payload is {} bytes; the cap is {} (--max-body-mb)",
                payload.len(),
                s.max_body
            )));
        }
        if s.host_calls.len() >= protocol::MAX_HOST_CALLS_IN_FLIGHT {
            return Err(Throw::type_error(format!(
                "at most {} host calls may be in flight",
                protocol::MAX_HOST_CALLS_IN_FLIGHT
            )));
        }
        let id = s.next_id.get();
        s.next_id.set(id.wrapping_add(1).max(1));
        protocol::write_frame(
            &mut s.chan,
            &WorkerMsg::HostCall { id, name },
            payload.as_bytes(),
        )
        .map_err(|e| Throw::type_error(format!("the channel to the host failed: {e}")))?;
        s.pending.insert(id);
        s.host_calls.insert(id);
        Ok(ctx.number(id as f64))
    });

    ctx.set_function(host, "loadStreams", |ctx, _| {
        let code = format!(
            "(function () {{ var exports = {{}}, module = {{ exports: exports }};\n{WEB_STREAMS}\nreturn exports; }})()"
        );
        ctx.eval(&code, WEB_STREAMS_URL)
            .map_err(|e| Throw::error(format!("loading web streams: {e}")))
    });

    let st = state.clone();
    ctx.set_function(host, "maxBody", move |ctx, _| {
        Ok(ctx.number(st.borrow().max_body as f64))
    });

    let st = state.clone();
    ctx.set_function(host, "fetchAbort", move |ctx, args| {
        let id = arg(args, 0).map(|v| v.to_number()).unwrap_or(-1.0);
        let mut s = st.borrow_mut();
        let id = id as u32;
        if s.pending.contains(&id) && s.aborted.insert(id) {
            let _ = protocol::write_frame(&mut s.chan, &WorkerMsg::Abort { id }, &[]);
        }
        Ok(ctx.undefined())
    });

    let st = state.clone();
    ctx.set_function(host, "timerSchedule", move |ctx, args| {
        let id = arg(args, 0).map(|v| v.to_number()).unwrap_or(-1.0);
        let ms = arg(args, 1).map(|v| v.to_number()).unwrap_or(0.0);
        if !(0.0..=u32::MAX as f64).contains(&id) {
            return Err(Throw::type_error("bad timer id"));
        }
        let ms = if ms.is_finite() && ms > 0.0 {
            ms.min(u32::MAX as f64)
        } else {
            0.0
        };
        let mut s = st.borrow_mut();
        s.timer_seq += 1;
        let seq = s.timer_seq;
        let due = Instant::now() + Duration::from_secs_f64(ms / 1000.0);
        s.timers.push(Reverse((due, seq, id as u32)));
        s.live_timers.insert(id as u32);
        Ok(ctx.undefined())
    });
    let st = state.clone();
    ctx.set_function(host, "timerCancel", move |ctx, args| {
        if let Some(id) = arg(args, 0).map(|v| v.to_number())
            && (0.0..=u32::MAX as f64).contains(&id)
        {
            st.borrow_mut().live_timers.remove(&(id as u32));
        }
        Ok(ctx.undefined())
    });

    ctx.set_function(host, "atob", |ctx, args| {
        let s: String = str_arg(args, 0, "data")?
            .chars()
            .filter(|c| !matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))
            .collect();
        let bad = || {
            Throw::named(
                "InvalidCharacterError",
                "The string to be decoded is not correctly encoded.",
            )
        };
        let trimmed = if s.len().is_multiple_of(4) {
            s.strip_suffix("==")
                .or_else(|| s.strip_suffix('='))
                .unwrap_or(&s)
        } else {
            &s
        };
        if trimmed.len() % 4 == 1 || trimmed.contains('=') {
            return Err(bad());
        }
        let bytes = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(trimmed)
            .map_err(|_| bad())?;
        Ok(ctx.string(&bytes.iter().map(|b| *b as char).collect::<String>()))
    });

    let st = state.clone();
    ctx.set_function(host, "done", move |ctx, args| {
        let json = str_arg(args, 0, "result")?;
        let mut s = st.borrow_mut();
        if s.outcome.is_none() {
            s.outcome = Some(Outcome::Done(json));
        }
        Ok(ctx.undefined())
    });
    let st = state.clone();
    ctx.set_function(host, "fail", move |ctx, args| {
        let get = |i: usize| args.get(i).map(|v| v.to_string_lossy()).unwrap_or_default();
        let mut s = st.borrow_mut();
        if s.outcome.is_none() {
            s.outcome = Some(Outcome::Failed {
                name: get(0),
                message: get(1),
                stack: get(2),
            });
        }
        Ok(ctx.undefined())
    });
}

fn url_components(u: &url::Url) -> String {
    let port = u.port().map(|p| p.to_string()).unwrap_or_default();
    let hostname = u.host_str().unwrap_or("").to_string();
    let host = if port.is_empty() {
        hostname.clone()
    } else {
        format!("{hostname}:{port}")
    };
    serde_json::json!({
        "href": u.as_str(),
        "origin": u.origin().ascii_serialization(),
        "protocol": format!("{}:", u.scheme()),
        "username": u.username(),
        "password": u.password().unwrap_or(""),
        "host": host,
        "hostname": hostname,
        "port": port,
        "pathname": u.path(),
        "search": u.query().filter(|q| !q.is_empty()).map(|q| format!("?{q}")).unwrap_or_default(),
        "hash": u.fragment().filter(|f| !f.is_empty()).map(|f| format!("#{f}")).unwrap_or_default(),
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_formatting_maps_through_source_maps() {
        let map = r#"{"version":3,"sources":["src/tool.ts"],"names":[],"mappings":";AAAA;AACA"}"#;
        let sm = sourcemap::SourceMap::from_slice(map.as_bytes()).unwrap();
        let out = format_error(
            "TypeError",
            "bad",
            "inner@sugarbun:bundle:3:1\n@sugarbun:prelude:10:2\n[native code]",
            "sugarbun:bundle",
            Some(&sm),
        );
        assert_eq!(
            out,
            "error: TypeError: bad\n    at inner (src/tool.ts:2:1)\n"
        );
    }
}
