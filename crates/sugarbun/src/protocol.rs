//! Messages on the socketpair between the supervisor and the worker.
//!
//! Each frame is a 4-byte big-endian length, then that many bytes. The bytes
//! are a 4-byte big-endian header length, a JSON header, and a raw body. The
//! worker sees this channel as file descriptor [`WORKER_FD`]; stdout stays the
//! JSON return value and stderr stays the logs.
//!
//! The parent treats every frame from the worker as hostile input and refuses
//! a length above [`MAX_WORKER_FRAME`] before reading the rest.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// The inherited descriptor the worker reads and writes frames on.
pub const WORKER_FD: i32 = 3;

/// The default cap on each request and response body (`--max-body-mb`).
pub const MAX_BODY: usize = 1024 * 1024;

/// Header budget on top of the body cap.
pub const HEADER_BUDGET: usize = 64 * 1024;

/// The largest frame the parent will read from the worker.
pub const MAX_WORKER_FRAME: usize = MAX_BODY + HEADER_BUDGET;

/// The largest frame the parent will read from the worker for a body cap.
pub fn max_worker_frame(max_body: usize) -> usize {
    max_body + HEADER_BUDGET
}

/// At most this many `fetch` calls may be waiting on the parent. A slot is
/// held until the parent's thread for that request has exited, so aborting
/// a request does not free its slot early.
pub const MAX_IN_FLIGHT: usize = 8;

/// At most this many `fetch` calls in one run, in total.
pub const MAX_FETCHES_PER_RUN: usize = 1024;

/// At most this many `sugarbun.hostCall` calls may wait on the host.
pub const MAX_HOST_CALLS_IN_FLIGHT: usize = 8;

/// The longest host-call name.
pub const MAX_HOST_CALL_NAME: usize = 128;

/// The largest chunk either side sends on a `sugarbun.hostStream`.
pub const STREAM_CHUNK: usize = 64 * 1024;

/// How many chunks each direction of a host stream may have unacknowledged.
/// Both sides start with this much credit; the receiver returns one credit
/// per chunk it consumes. A sender that goes past its credit breaks the
/// protocol, so each stream holds at most this many chunks in memory per
/// direction.
pub const STREAM_WINDOW: u32 = 4;

/// At most this many `sugarbun.hostStream`s may be open in one call. They
/// also count toward [`MAX_HOST_CALLS_IN_FLIGHT`]. It is also each warm
/// worker's number of stream slots: a stream's handler holds one until it
/// returns, which the guest can put off until the call's deadline, so a
/// guest's open streams hold only its own worker's slots.
pub const MAX_STREAMS_IN_FLIGHT: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// A bundled tool: call the default export.
    Module,
    /// `sugarbun eval`: the completion value of the script is the result.
    Eval,
    /// A warm worker: no script in the init frame. [`ParentMsg::Load`] binds
    /// it to one bundle, and each [`ParentMsg::Call`] runs in a fresh
    /// global context.
    Warm,
}

/// First frame, parent to worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Init {
    pub mode: Mode,
    pub code: String,
    pub source_url: String,
    pub source_map: Option<String>,
    /// The raw `--args` JSON, already validated by the parent. With
    /// `export`, the `{"names": [...], "args": {...}}` call from
    /// [`crate::toolkit::map_args`].
    pub args: Option<String>,
    /// Call this named export instead of the default export.
    #[serde(default)]
    pub export: Option<String>,
    /// Granted names only. `None` means granted but unset.
    pub env: Vec<(String, Option<String>)>,
    /// Canonical absolute prefixes.
    pub read_prefixes: Vec<String>,
    /// Cap on each `fetch` request body, in bytes.
    pub max_body: usize,
    /// Warm worker: keep one global context and loaded module across calls.
    #[serde(default)]
    pub stateful: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum WorkerMsg {
    /// Warm startup completed, including the selected kernel policy.
    Ready {},
    /// Startup failed before a guest context was created.
    StartupFailed { message: String },
    /// Bounded parent-mediated file read; grants are checked by the parent.
    Read { id: u32, path: String },
    /// Parent-mediated file write; `--allow-write` grants are checked and the
    /// I/O is done by the parent. The body is the data for create/overwrite.
    Write {
        id: u32,
        path: String,
        op: crate::fs_write::WriteOp,
    },
    /// The guest aborted this request (`AbortSignal`). The parent stops the
    /// HTTP call and sends no answer for it.
    Abort { id: u32 },
    Fetch {
        id: u32,
        method: String,
        url: String,
        headers: Vec<(String, String)>,
    },
    /// `sugarbun.hostCall(name, payload, bytes?)`: the body is the payload
    /// as JSON followed by `bin` bytes of binary attachment. The parent
    /// answers with [`ParentMsg::HostResult`] for the same id.
    HostCall {
        id: u32,
        name: String,
        #[serde(default)]
        bin: usize,
    },
    /// `sugarbun.hostStream(name, payload)`: the body is the payload as
    /// JSON. The id shares the host-call admission budget and is settled by
    /// [`ParentMsg::HostResult`].
    #[serde(rename = "stream_open")]
    StreamOpen { id: u32, name: String },
    /// One chunk (at most [`STREAM_CHUNK`] bytes, the body) of a stream the
    /// guest writes. Spends one credit.
    #[serde(rename = "stream_chunk")]
    StreamChunk { id: u32 },
    /// The guest closed its writable side: no more chunks.
    #[serde(rename = "stream_end")]
    StreamEnd { id: u32 },
    /// The guest aborted its writable side or cancelled its readable side.
    #[serde(rename = "stream_abort")]
    StreamAbort { id: u32 },
    /// The guest consumed `n` chunks the host sent and grants that much
    /// more credit.
    #[serde(rename = "stream_credit")]
    StreamCredit { id: u32, n: u32 },
    /// Answer to [`ParentMsg::Load`]. `error` is set when the worker refused.
    Loaded { hash: String, error: Option<String> },
    /// Answer to [`ParentMsg::Call`]. The body is `value_len` bytes of value
    /// (the JSON result, or the formatted error for `guest` and `internal`)
    /// followed by the call's captured stderr.
    Result {
        call: u64,
        status: CallStatus,
        value_len: usize,
    },
}

impl WorkerMsg {
    /// The largest body this message may carry, when that is fixed by the
    /// protocol rather than by the run's caps. The parent checks it before it
    /// allocates the body, so a small message cannot carry a large one.
    pub fn fixed_body_cap(&self) -> Option<usize> {
        match self {
            WorkerMsg::StreamChunk { .. } => Some(STREAM_CHUNK),
            WorkerMsg::Ready {}
            | WorkerMsg::StartupFailed { .. }
            | WorkerMsg::Read { .. }
            | WorkerMsg::Abort { .. }
            | WorkerMsg::StreamEnd { .. }
            | WorkerMsg::StreamAbort { .. }
            | WorkerMsg::StreamCredit { .. }
            | WorkerMsg::Loaded { .. } => Some(0),
            WorkerMsg::Fetch { .. }
            | WorkerMsg::Write { .. }
            | WorkerMsg::HostCall { .. }
            | WorkerMsg::StreamOpen { .. }
            | WorkerMsg::Result { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallStatus {
    Ok,
    /// The tool threw, returned a non-JSON value, or never settled.
    Guest,
    /// The result was over the call's `max_stdout`; no value is sent.
    Over,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ParentMsg {
    ReadResult {
        id: u32,
        error: Option<(String, String)>,
    },
    /// Answer to [`WorkerMsg::Write`]: `error` is (name, message) on failure.
    WriteResult {
        id: u32,
        error: Option<(String, String)>,
        /// Line count after `insertLines`.
        #[serde(default)]
        lines: Option<u64>,
    },
    Response {
        id: u32,
        status: u16,
        status_text: String,
        url: String,
        redirected: bool,
        headers: Vec<(String, String)>,
    },
    Error {
        id: u32,
        message: String,
    },
    /// An aborted request's parent thread has finished. The worker already
    /// rejected the promise; this only releases the worker's slot.
    Aborted {
        id: u32,
    },
    /// Answer to [`WorkerMsg::HostCall`] or [`WorkerMsg::StreamOpen`]. The
    /// body is the result as JSON followed by `bin` bytes of binary answer
    /// when `ok`, else the error message. For a stream it also closes the
    /// guest's readable side after the chunks already sent.
    HostResult {
        id: u32,
        ok: bool,
        #[serde(default)]
        bin: usize,
    },
    /// One chunk (the body) the host sends on a stream. Spends one credit.
    #[serde(rename = "stream_chunk")]
    StreamChunk {
        id: u32,
    },
    /// The host consumed `n` chunks the guest wrote and grants that much
    /// more credit.
    #[serde(rename = "stream_credit")]
    StreamCredit {
        id: u32,
        n: u32,
    },
    /// Warm worker: bind to this bundle (code in the body). A worker bound
    /// to another hash refuses.
    Load {
        hash: String,
        source_url: String,
        source_map: Option<String>,
    },
    /// Warm worker: call one export of the loaded bundle (or the default
    /// export when `export` is `None`), with this call's grants.
    Call {
        call: u64,
        #[serde(default)]
        export: Option<String>,
        /// From [`crate::toolkit::map_args`] for a named export, or raw JSON
        /// for a default export.
        #[serde(default)]
        args: Option<String>,
        env: Vec<(String, Option<String>)>,
        read_prefixes: Vec<String>,
        max_body: usize,
        max_stdout: usize,
        max_stderr: usize,
    },
}

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    TooLarge(usize),
    Malformed(String),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "{e}"),
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes is over the cap"),
            FrameError::Malformed(m) => write!(f, "malformed frame: {m}"),
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        FrameError::Io(e)
    }
}

pub fn encode<H: Serialize>(header: &H, body: &[u8]) -> Vec<u8> {
    let h = serde_json::to_vec(header).expect("headers serialize");
    let total = 4 + h.len() + body.len();
    let mut out = Vec::with_capacity(4 + total);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(&(h.len() as u32).to_be_bytes());
    out.extend_from_slice(&h);
    out.extend_from_slice(body);
    out
}

pub fn write_frame<W: Write, H: Serialize>(w: &mut W, header: &H, body: &[u8]) -> io::Result<()> {
    w.write_all(&encode(header, body))?;
    w.flush()
}

/// Read one frame. `Ok(None)` is a clean end of stream.
pub fn read_frame<R: Read, H: for<'de> Deserialize<'de>>(
    r: &mut R,
    max: usize,
) -> Result<Option<(H, Vec<u8>)>, FrameError> {
    read_frame_capped(r, max, |_: &H| None)
}

/// Read one frame, as [`read_frame`], and refuse it when its body is longer
/// than `body_cap` allows for its header. The header is read and parsed
/// first, so a refused body is never allocated.
pub fn read_frame_capped<R: Read, H: for<'de> Deserialize<'de>>(
    r: &mut R,
    max: usize,
    body_cap: impl Fn(&H) -> Option<usize>,
) -> Result<Option<(H, Vec<u8>)>, FrameError> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        return Err(FrameError::TooLarge(len));
    }
    if len < 4 {
        return Err(FrameError::Malformed("short frame".into()));
    }
    let mut hlen = [0u8; 4];
    r.read_exact(&mut hlen)?;
    let hlen = u32::from_be_bytes(hlen) as usize;
    if 4 + hlen > len {
        return Err(FrameError::Malformed(
            "header length past end of frame".into(),
        ));
    }
    let mut hbuf = vec![0u8; hlen];
    r.read_exact(&mut hbuf)?;
    let header: H =
        serde_json::from_slice(&hbuf).map_err(|e| FrameError::Malformed(e.to_string()))?;
    let body_len = len - 4 - hlen;
    if let Some(cap) = body_cap(&header)
        && body_len > cap
    {
        return Err(FrameError::Malformed(format!(
            "a body of {body_len} bytes is over this message's cap of {cap}"
        )));
    }
    let mut body = vec![0u8; body_len];
    r.read_exact(&mut body)?;
    Ok(Some((header, body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let msg = WorkerMsg::Fetch {
            id: 7,
            method: "POST".into(),
            url: "https://a.example/x".into(),
            headers: vec![("a".into(), "b".into())],
        };
        let bytes = encode(&msg, b"hello");
        let (back, body): (WorkerMsg, Vec<u8>) = read_frame(&mut &bytes[..], MAX_WORKER_FRAME)
            .unwrap()
            .unwrap();
        let WorkerMsg::Fetch { id, method, .. } = back else {
            panic!("not a fetch")
        };
        assert_eq!(
            (id, method.as_str(), body.as_slice()),
            (7, "POST", &b"hello"[..])
        );
    }

    #[test]
    fn oversize_length_refused_before_reading() {
        let mut bytes = ((MAX_WORKER_FRAME + 1) as u32).to_be_bytes().to_vec();
        // No body follows: a reader that tried to read it would hit EOF instead.
        let r: Result<Option<(WorkerMsg, Vec<u8>)>, _> =
            read_frame(&mut &bytes[..], MAX_WORKER_FRAME);
        assert!(matches!(r, Err(FrameError::TooLarge(_))));
        bytes.clear();
        let r: Result<Option<(WorkerMsg, Vec<u8>)>, _> = read_frame(&mut &bytes[..], 10);
        assert!(matches!(r, Ok(None)));
    }

    #[test]
    fn malformed_header_rejected() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&8u32.to_be_bytes());
        bytes.extend_from_slice(&100u32.to_be_bytes());
        bytes.extend_from_slice(b"{}{}");
        let r: Result<Option<(WorkerMsg, Vec<u8>)>, _> = read_frame(&mut &bytes[..], 1000);
        assert!(matches!(r, Err(FrameError::Malformed(_))));
    }

    /// The header announces a body over the message's fixed cap; none of
    /// the body follows, so a reader that allocated and read it would hit
    /// EOF instead of refusing it.
    fn announce(msg: &WorkerMsg, body_len: usize) -> Vec<u8> {
        let h = serde_json::to_vec(msg).unwrap();
        let mut bytes = ((4 + h.len() + body_len) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(&(h.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&h);
        bytes
    }

    #[test]
    fn fixed_body_caps_refused_before_reading_the_body() {
        let cap = |m: &WorkerMsg| m.fixed_body_cap();
        for (msg, len) in [
            (WorkerMsg::StreamChunk { id: 1 }, STREAM_CHUNK + 1),
            (WorkerMsg::StreamCredit { id: 1, n: 1 }, 1),
            (WorkerMsg::Abort { id: 1 }, 1 << 20),
        ] {
            let bytes = announce(&msg, len);
            let r = read_frame_capped(&mut &bytes[..], MAX_WORKER_FRAME * 4, cap);
            assert!(matches!(r, Err(FrameError::Malformed(_))), "{msg:?}");
        }
        // At the cap the body is read as usual.
        let mut bytes = announce(&WorkerMsg::StreamChunk { id: 1 }, STREAM_CHUNK);
        bytes.resize(bytes.len() + STREAM_CHUNK, 7);
        let (_, body) = read_frame_capped(&mut &bytes[..], MAX_WORKER_FRAME, cap)
            .unwrap()
            .unwrap();
        assert_eq!(body.len(), STREAM_CHUNK);
    }
}
