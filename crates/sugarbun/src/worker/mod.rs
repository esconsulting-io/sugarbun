//! The worker process: one context, one script, then exit.
//!
//! The supervisor re-execs the sugarbun binary with `--worker`, an empty
//! environment, and the channel on descriptor [`WORKER_FD`]. The worker has
//! no HTTP client. `fetch` writes a frame to the parent and the job pump
//! settles the promise when the response frame arrives.
//!
//! Exit status: 0 with the JSON result on stdout, 1 for a guest failure with
//! the error on stderr, 70 for an internal failure.

pub mod crypto;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::rc::Rc;

use base64::Engine as _;

use crate::engine::{Context, HostResult, Throw, Value};
use crate::permissions::{ReadDenied, check_read};
use crate::protocol::{self, Init, MAX_BODY, MAX_IN_FLIGHT, Mode, ParentMsg, WORKER_FD, WorkerMsg};
use crypto::{CryptoError, Hash};

const PRELUDE: &str = include_str!("prelude.js");

pub const EXIT_OK: i32 = 0;
pub const EXIT_GUEST: i32 = 1;
pub const EXIT_INTERNAL: i32 = 70;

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
    /// `None` in the trusted in-process engine, which has no parent.
    chan: Option<UnixStream>,
    next_id: u32,
    in_flight: usize,
    outcome: Option<Outcome>,
    env: HashMap<String, Option<String>>,
    read_prefixes: Vec<PathBuf>,
}

fn worker(mut chan: UnixStream) -> Result<i32, String> {
    let (init, _): (Init, Vec<u8>) = protocol::read_frame(&mut chan, usize::MAX)
        .map_err(|e| format!("reading the init frame: {e}"))?
        .ok_or("the supervisor closed the channel before sending the script")?;

    let state = Rc::new(RefCell::new(State {
        chan: Some(chan.try_clone().map_err(|e| e.to_string())?),
        next_id: 1,
        in_flight: 0,
        outcome: None,
        env: init.env.iter().cloned().collect(),
        read_prefixes: init.read_prefixes.iter().map(PathBuf::from).collect(),
    }));

    let ctx = Context::new()?;
    let host = ctx
        .eval("({})", "sugarbun:host")
        .map_err(|e| e.to_string())?;
    install_host(&ctx, &host, &state);
    let prelude = ctx
        .eval(PRELUDE, "sugarbun:prelude")
        .map_err(|e| format!("prelude: {e}"))?;
    let api = prelude.call(&[host]).map_err(|e| format!("prelude: {e}"))?;

    match init.mode {
        Mode::Module => match ctx.eval(&init.code, &init.source_url) {
            Ok(_) => {
                let args = match &init.args {
                    Some(a) => ctx.string(a),
                    None => ctx.undefined(),
                };
                api.get("start")
                    .call(&[args])
                    .map_err(|e| format!("start: {e}"))?;
            }
            Err(e) => fail_from_js_error(&state, e, &init.source_url),
        },
        Mode::Eval => match ctx.eval(&init.code, &init.source_url) {
            Ok(v) => {
                api.get("finishEval")
                    .call(&[v])
                    .map_err(|e| format!("finishEval: {e}"))?;
            }
            Err(e) => fail_from_js_error(&state, e, &init.source_url),
        },
    }

    pump(&ctx, &api, &state, &mut chan, &init.source_url);

    let outcome = state.borrow_mut().outcome.take();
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

fn fail_from_js_error(state: &Rc<RefCell<State>>, e: crate::engine::JsError, source_url: &str) {
    let stack = if e.stack.trim().is_empty() && e.line > 0 {
        format!("@{source_url}:{}:{}", e.line, e.column)
    } else {
        e.stack
    };
    state.borrow_mut().outcome = Some(Outcome::Failed {
        name: if e.name.is_empty() {
            "Error".into()
        } else {
            e.name
        },
        message: e.message,
        stack,
    });
}

/// Pump the job queue: microtasks drain after every call into the engine,
/// so the only thing left to wait for is a `fetch` response from the parent.
/// There are no timers, so no pending fetch and no result means the result
/// promise can never settle.
fn pump(
    ctx: &Context,
    api: &Value<'_>,
    state: &Rc<RefCell<State>>,
    chan: &mut UnixStream,
    source_url: &str,
) {
    loop {
        {
            let s = state.borrow();
            if s.outcome.is_some() {
                return;
            }
            if s.in_flight == 0 {
                drop(s);
                state.borrow_mut().outcome = Some(Outcome::Failed {
                    name: "Error".into(),
                    message: "the tool's promise never settled (nothing left to wait for)".into(),
                    stack: String::new(),
                });
                return;
            }
        }
        let frame: Result<Option<(ParentMsg, Vec<u8>)>, _> = protocol::read_frame(chan, usize::MAX);
        let settle = api.get("settleFetch");
        let result = match frame {
            Ok(Some((
                ParentMsg::Response {
                    id,
                    status,
                    status_text,
                    url,
                    redirected,
                    headers,
                },
                body,
            ))) => {
                state.borrow_mut().in_flight -= 1;
                let meta = serde_json::json!({
                    "status": status, "status_text": status_text, "url": url,
                    "redirected": redirected, "headers": headers,
                });
                let body = match ctx.bytes(&body) {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = api.get("fail").call(&[ctx.string(&e.to_string())]);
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
            Ok(Some((ParentMsg::Error { id, message }, _))) => {
                state.borrow_mut().in_flight -= 1;
                settle.call(&[
                    ctx.number(id as f64),
                    ctx.boolean(false),
                    ctx.undefined(),
                    ctx.null(),
                    ctx.string(&message),
                ])
            }
            Ok(None) | Err(_) => {
                state.borrow_mut().in_flight = 0;
                api.get("rejectAllFetches")
                    .call(&[ctx.string("the fetch channel to the parent closed")])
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
        if line.is_empty() || line.contains("sugarbun:prelude") {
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

fn install_host(ctx: &Context, host: &Value<'_>, state: &Rc<RefCell<State>>) {
    ctx.set_function(host, "stderr", |ctx, args| {
        let s = args
            .first()
            .map(|v| v.to_string_lossy())
            .unwrap_or_default();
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

    let st = state.clone();
    let read = move |args: &[Value<'_>]| -> Result<Vec<u8>, Throw> {
        let path = str_arg(args, 0, "path")?;
        let prefixes = st.borrow().read_prefixes.clone();
        let canon = check_read(&path, &prefixes).map_err(|d| match d {
            ReadDenied::Denied(p) => Throw::named(
                "PermissionDenied",
                format!("read access to {p:?} denied; grant a prefix with --allow-read"),
            ),
            ReadDenied::NotFound(p) => Throw::named("NotFound", format!("no such file: {p:?}")),
        })?;
        let mut f = std::fs::File::open(&canon)
            .map_err(|e| Throw::named("NotFound", format!("{path:?}: {e}")))?;
        if f.metadata().map(|m| m.is_dir()).unwrap_or(false) {
            return Err(Throw::type_error(format!("{path:?} is a directory")));
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)
            .map_err(|e| Throw::error(format!("{path:?}: {e}")))?;
        Ok(buf)
    };
    let read = Rc::new(read);
    let r = read.clone();
    ctx.set_function(host, "readText", move |ctx, args| {
        let bytes = r(args)?;
        let s = String::from_utf8(bytes)
            .map_err(|_| Throw::type_error("file is not valid UTF-8; use readBytes"))?;
        Ok(ctx.string(&s))
    });
    let r = read.clone();
    ctx.set_function(host, "readBytes", move |ctx, args| {
        bytes_out(ctx, &r(args)?)
    });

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
        if body.len() > MAX_BODY {
            return Err(Throw::type_error(format!(
                "request body is {} bytes; the cap is {MAX_BODY}",
                body.len()
            )));
        }
        let mut s = st.borrow_mut();
        if s.chan.is_none() {
            return Err(Throw::type_error(
                "fetch is not available in the in-process engine; use run() for network access",
            ));
        }
        if s.in_flight >= MAX_IN_FLIGHT {
            return Err(Throw::type_error(format!(
                "at most {MAX_IN_FLIGHT} fetch calls may be in flight"
            )));
        }
        let id = s.next_id;
        s.next_id += 1;
        let msg = WorkerMsg::Fetch {
            id,
            method: meta.method,
            url: meta.url,
            headers: meta.headers,
        };
        protocol::write_frame(s.chan.as_mut().expect("checked above"), &msg, &body).map_err(
            |e| Throw::type_error(format!("the fetch channel to the parent failed: {e}")),
        )?;
        s.in_flight += 1;
        Ok(ctx.number(id as f64))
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

/// Trusted, in-process evaluation: the same globals and grant checks as the
/// worker, inside the caller's process. No cgroup, no rlimits, no kill, and
/// no `fetch` (there is no parent to send it to). Not a sandbox.
pub struct Embedded {
    ctx: Context,
    state: Rc<RefCell<State>>,
}

impl Embedded {
    pub fn new(grants: &crate::Grants) -> Result<Self, String> {
        let prefixes = grants
            .canonical_read_prefixes()
            .map_err(|e| e.to_string())?;
        let state = Rc::new(RefCell::new(State {
            chan: None,
            next_id: 1,
            in_flight: 0,
            outcome: None,
            env: grants
                .env_names
                .iter()
                .map(|n| (n.clone(), std::env::var(n).ok()))
                .collect(),
            read_prefixes: prefixes,
        }));
        let ctx = Context::new()?;
        {
            let host = ctx
                .eval("({})", "sugarbun:host")
                .map_err(|e| e.to_string())?;
            install_host(&ctx, &host, &state);
            let prelude = ctx
                .eval(PRELUDE, "sugarbun:prelude")
                .map_err(|e| format!("prelude: {e}"))?;
            let api = prelude.call(&[host]).map_err(|e| format!("prelude: {e}"))?;
            ctx.global().set("__sugarbun_api_tmp", &api);
            ctx.eval(
                "Object.defineProperty(globalThis, '__sugarbun_api', { value: globalThis.__sugarbun_api_tmp }); delete globalThis.__sugarbun_api_tmp;",
                "sugarbun:host",
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Embedded { ctx, state })
    }

    /// Evaluate `code` and return `JSON.stringify` of its value (awaited if
    /// it is a promise). State persists between calls.
    pub fn eval(&self, code: &str) -> Result<String, String> {
        const URL: &str = "sugarbun:eval";
        self.state.borrow_mut().outcome = None;
        match self.ctx.eval(code, URL) {
            Ok(v) => {
                let api = self.ctx.global().get("__sugarbun_api");
                api.get("finishEval")
                    .call(&[v])
                    .map_err(|e| e.to_string())?;
            }
            Err(e) => fail_from_js_error(&self.state, e, URL),
        }
        match self.state.borrow_mut().outcome.take() {
            Some(Outcome::Done(json)) => Ok(json),
            Some(Outcome::Failed {
                name,
                message,
                stack,
            }) => Err(format_error(&name, &message, &stack, URL, None)
                .trim_end()
                .to_string()),
            None => Err(
                "the value's promise did not settle (in-process eval has no fetch and no timers)"
                    .into(),
            ),
        }
    }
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
    fn embedded_eval_keeps_state_and_grants() {
        let mut g = crate::Grants::default();
        g.add_env_name("SUGARBUN_TEST_UNSET_VAR").unwrap();
        let e = Embedded::new(&g).unwrap();
        assert_eq!(e.eval("1 + 1").unwrap(), "2");
        assert_eq!(e.eval("globalThis.k = 40; k + 2").unwrap(), "42");
        assert_eq!(e.eval("k").unwrap(), "40");
        assert_eq!(
            e.eval("Promise.resolve({ a: [1] })").unwrap(),
            r#"{"a":[1]}"#
        );
        assert_eq!(
            e.eval("sugarbun.env.get('SUGARBUN_TEST_UNSET_VAR')")
                .unwrap(),
            "null"
        );
        assert_eq!(e.eval("sugarbun.env.get('HOME')").unwrap(), "null");
        assert!(
            e.eval("throw new RangeError('x')")
                .unwrap_err()
                .contains("RangeError: x")
        );
        assert!(e.eval("undefined").unwrap_err().contains("undefined"));
        assert!(
            e.eval("fetch('https://example.com').then(() => 1)")
                .unwrap_err()
                .contains("not available in the in-process engine")
        );
        assert!(
            e.eval("new Promise(() => {})")
                .unwrap_err()
                .contains("did not settle")
        );
        assert_eq!(e.eval("crypto.randomUUID().length").unwrap(), "36");
    }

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
