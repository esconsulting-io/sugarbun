//! Warm workers: one sandboxed worker process kept alive and reused for
//! one bundle.
//!
//! [`WarmWorker::spawn`] starts a worker under the same cgroup leaf (or
//! rlimits and memory watchdog), process group, empty environment, and
//! socketpair as a one-shot run. [`WarmWorker::load`] binds it to one
//! toolkit bundle, by hash; a second load of another hash is refused, by
//! this side and by the worker. Each [`WarmWorker::call`] runs one export
//! in a brand-new JavaScriptCore global context with that call's grants and
//! deadline, so no globals or module state carry over between calls. A
//! timeout, a crash, an OOM kill, or a broken frame kills the worker
//! process; the caller spawns a new one. The worker exits as soon as its
//! channel closes, so dropping a `WarmWorker` (or killing the process that
//! owns it) ends it.
//!
//! Pooling, queueing, and deciding which caller gets which worker are the
//! embedder's job. One worker runs one call at a time.

// `spawn` on Android does not start a process. The rest of this file is the
// Linux and macOS worker, still type-checked here, and uncalled on Android.
#![cfg_attr(target_os = "android", allow(dead_code))]

#[cfg(not(target_os = "android"))]
use std::io::Read;
#[cfg(not(target_os = "android"))]
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::artifact::BundleArtifact;
use crate::permissions::{GrantOverrides, Grants, Limits};
use crate::protocol::{self, CallStatus, ParentMsg, WorkerMsg};
#[cfg(not(target_os = "android"))]
use crate::protocol::{FrameError, HEADER_BUDGET, Init, Mode};
use crate::supervisor::{
    ACTIVE, Channel, DEFAULT_MAX_STDERR, DEFAULT_MAX_STDOUT, FetchServer, HeadTail, MemoryLimit,
};
#[cfg(not(target_os = "android"))]
use crate::supervisor::{channel_pair, spawn_error, worker_command};
use crate::toolkit::{self, ToolPreview};
use crate::{Error, LimitKind, Result, net};

/// How long `load` waits for the worker to acknowledge a bundle.
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
/// How much of the worker process's own stderr (not the guest's) is kept
/// for error messages.
const WORKER_STDERR: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct WorkerOptions {
    /// Memory and CPU caps for the worker process, and the fetch body cap.
    /// The wall-clock limit is per call.
    pub limits: Limits,
    /// The sugarbun binary to exec as the worker. Defaults to
    /// `SUGARBUN_CLI`, then the current executable.
    pub worker_exe: Option<PathBuf>,
    /// A call whose JSON result is over this many bytes fails (limit).
    pub max_stdout_bytes: usize,
    /// At most this much of a call's stderr is kept.
    pub max_stderr_bytes: usize,
    /// Keep one JavaScriptCore global context and loaded module across calls
    /// instead of starting a fresh context per call. Off by default.
    ///
    /// Grants, stderr capture, and pending async handles still reset per call,
    /// but `globalThis` and module-level state (including values cached from a
    /// prior call's `env`/`read` grants) persist. Do not share one stateful
    /// worker across untrusted callers or differing grant boundaries.
    pub stateful: bool,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        WorkerOptions {
            limits: Limits::default(),
            worker_exe: None,
            max_stdout_bytes: DEFAULT_MAX_STDOUT,
            max_stderr_bytes: DEFAULT_MAX_STDERR,
            stateful: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CallOutput {
    /// `JSON.stringify` of the return value.
    pub value_json: String,
    /// The call's console output, capped like a run's stderr.
    pub stderr: Vec<u8>,
    /// From sending the call to its result.
    pub wall: Duration,
}

/// A call that produced no result.
#[derive(Debug)]
pub struct CallError {
    pub error: Error,
    /// The call's console output, when the worker got as far as sending it.
    pub stderr: Vec<u8>,
    /// False when the worker was killed (timeout, crash, memory) or is
    /// otherwise gone; spawn a new one.
    pub worker_alive: bool,
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

impl std::error::Error for CallError {}

impl From<Error> for CallError {
    fn from(error: Error) -> Self {
        CallError {
            error,
            stderr: vec![],
            worker_alive: true,
        }
    }
}

/// What the call loop waits for: frames from the worker, and answers from
/// the embedder's host-call handler, on one channel so one deadline covers
/// both.
enum Event {
    Frame(WorkerMsg, Vec<u8>),
    /// The worker sent a frame that is over the cap or malformed.
    Broken(String),
    /// The worker's channel reached end of stream.
    Closed,
    Host {
        id: u32,
        result: HostAnswer,
    },
}

/// A host's answer: JSON plus an optional binary attachment, or an error
/// message.
type HostAnswer = std::result::Result<(serde_json::Value, Vec<u8>), String>;

/// The embedder's side of `sugarbun.hostCall` and `sugarbun.hostStream` in
/// the guest.
///
/// Each method is a borrowed, synchronous dispatch hook on the supervisor
/// thread. It MUST return promptly: the supervisor cannot enforce a deadline
/// while arbitrary borrowed code blocks it. Use [`HostExecutor`] for blocking
/// owned work, or enqueue work yourself and return. A reply sent after the
/// call ends is discarded. Timeout never rolls back external host side
/// effects.
pub trait HostHandler {
    /// `sugarbun.hostCall(name, payload)` with no binary attachment.
    fn call(&mut self, name: &str, payload: serde_json::Value, reply: HostReply);

    /// `sugarbun.hostCall(name, payload, bytes)`: a JSON payload plus a
    /// binary attachment. Answer with [`HostReply::send`] or
    /// [`HostReply::send_bytes`]. The default refuses.
    fn call_bytes(
        &mut self,
        name: &str,
        payload: serde_json::Value,
        bytes: Vec<u8>,
        reply: HostReply,
    ) {
        let _ = (name, payload, bytes);
        reply.send(Err("this host does not accept bytes in host calls".into()));
    }

    /// `sugarbun.hostStream(name, payload)`. `stream` is `Send + Sync`: move
    /// it to a thread that reads with [`HostStream::recv`], writes with
    /// [`HostStream::send`] and answers with [`HostStream::finish`]. The
    /// default refuses.
    ///
    /// Do not call `recv` or `send` inside this method: it runs on the
    /// supervisor thread, which is the thread that delivers the guest's
    /// chunks and credit, so either call would wait until the deadline.
    /// [`HostExecutor::with_streams`] moves the stream to a thread for you.
    /// The guest decides how long a stream stays open (up to the call's
    /// deadline). Each warm worker has [`protocol::MAX_STREAMS_IN_FLIGHT`]
    /// stream slots, and a `HostStream` holds one until it is dropped, so
    /// drop it when your work is done: while a worker's slots are held, its
    /// further streams are refused.
    fn stream(&mut self, name: &str, payload: serde_json::Value, stream: HostStream) {
        let _ = (name, payload);
        stream.finish(Err("this host does not accept streams".into()));
    }
}

impl<F: FnMut(&str, serde_json::Value, HostReply)> HostHandler for F {
    fn call(&mut self, name: &str, payload: serde_json::Value, reply: HostReply) {
        self(name, payload, reply)
    }
}

/// An owned scheduler for blocking host operations. Jobs hold their own data
/// and callback (`Send + Sync + 'static`); no borrowed handler or C context is
/// detached. Across all executors at most eight host-call jobs run, with no
/// waiting queue. Saturation rejects immediately. Jobs that ignore
/// cancellation keep a slot until they actually return, even after the guest
/// times out.
///
/// Stream jobs do not use those eight slots. The guest decides how long a
/// stream stays open (up to the call's deadline), so a shared pool would let
/// one guest's open streams refuse everyone else's. Instead each warm worker
/// has [`protocol::MAX_STREAMS_IN_FLIGHT`] stream slots of its own, and a
/// stream job holds its slot until its handler returns. A guest that leaves
/// streams open delays only its own worker's streams, and stream threads
/// stay bounded by the workers you run.
#[derive(Clone)]
pub struct HostExecutor {
    handler: Arc<OwnedHostOperation>,
    bytes: Option<Arc<OwnedBytesOperation>>,
    streams: Option<Arc<OwnedStreamOperation>>,
}
type OwnedHostOperation = dyn Fn(&str, serde_json::Value, HostReply) + Send + Sync;
type OwnedBytesOperation = dyn Fn(&str, serde_json::Value, Vec<u8>, HostReply) + Send + Sync;
type OwnedStreamOperation = dyn Fn(&str, serde_json::Value, HostStream) + Send + Sync;
/// Host-call jobs running across all executors.
static HOST_JOBS: AtomicUsize = AtomicUsize::new(0);
/// Host-call jobs that run at once.
const HOST_JOB_SLOTS: usize = 8;
struct HostPermit;
impl Drop for HostPermit {
    fn drop(&mut self) {
        HOST_JOBS.fetch_sub(1, Ordering::SeqCst);
    }
}
impl HostExecutor {
    pub fn new(
        handler: impl Fn(&str, serde_json::Value, HostReply) + Send + Sync + 'static,
    ) -> Self {
        Self {
            handler: Arc::new(handler),
            bytes: None,
            streams: None,
        }
    }

    /// Also answer host calls that carry bytes. Without this they are refused.
    pub fn with_bytes(
        mut self,
        handler: impl Fn(&str, serde_json::Value, Vec<u8>, HostReply) + Send + Sync + 'static,
    ) -> Self {
        self.bytes = Some(Arc::new(handler));
        self
    }

    /// Also serve host streams. Without this they are refused.
    pub fn with_streams(
        mut self,
        handler: impl Fn(&str, serde_json::Value, HostStream) + Send + Sync + 'static,
    ) -> Self {
        self.streams = Some(Arc::new(handler));
        self
    }

    /// Run `job` on its own thread under a host-call permit, or hand the
    /// refusal to `refuse` when all eight are busy.
    fn spawn(job: impl FnOnce() + Send + 'static, refuse: impl FnOnce(String)) {
        if HOST_JOBS
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < HOST_JOB_SLOTS).then_some(n + 1)
            })
            .is_err()
        {
            refuse("host callback capacity exhausted (eight active jobs)".into());
            return;
        }
        let permit = HostPermit;
        // If spawning fails the closure drops its reply (an error response)
        // and its permit. Panic in user code likewise releases both.
        let _ = thread::Builder::new()
            .name("sugarbun-host".into())
            .spawn(move || {
                let _permit = permit;
                job();
            });
    }
}
impl HostHandler for HostExecutor {
    fn call(&mut self, name: &str, payload: serde_json::Value, reply: HostReply) {
        if reply.is_cancelled() {
            return;
        }
        let handler = self.handler.clone();
        let name = name.to_owned();
        let slot = Arc::new(Mutex::new(Some(reply)));
        let job_slot = slot.clone();
        Self::spawn(
            move || {
                let taken = job_slot.lock().unwrap().take();
                if let Some(reply) = taken
                    && !reply.is_cancelled()
                {
                    handler(&name, payload, reply);
                }
            },
            |e| {
                if let Some(reply) = slot.lock().unwrap().take() {
                    reply.send(Err(e));
                }
            },
        );
    }

    fn call_bytes(
        &mut self,
        name: &str,
        payload: serde_json::Value,
        bytes: Vec<u8>,
        reply: HostReply,
    ) {
        let Some(handler) = self.bytes.clone() else {
            reply.send(Err("this host does not accept bytes in host calls".into()));
            return;
        };
        if reply.is_cancelled() {
            return;
        }
        let name = name.to_owned();
        let slot = Arc::new(Mutex::new(Some(reply)));
        let job_slot = slot.clone();
        Self::spawn(
            move || {
                let taken = job_slot.lock().unwrap().take();
                if let Some(reply) = taken
                    && !reply.is_cancelled()
                {
                    handler(&name, payload, bytes, reply);
                }
            },
            |e| {
                if let Some(reply) = slot.lock().unwrap().take() {
                    reply.send(Err(e));
                }
            },
        );
    }

    fn stream(&mut self, name: &str, payload: serde_json::Value, stream: HostStream) {
        let Some(handler) = self.streams.clone() else {
            stream.finish(Err("this host does not accept streams".into()));
            return;
        };
        if stream.is_cancelled() {
            return;
        }
        let name = name.to_owned();
        // The worker's stream slot, held until the handler returns even if
        // it drops the stream earlier: this thread is what the slot bounds.
        let slot = stream.slot.clone();
        // If spawning fails the closure drops the stream (an error answer)
        // and the slot. Panic in user code likewise releases both.
        let _ = thread::Builder::new()
            .name("sugarbun-host-stream".into())
            .spawn(move || {
                let _slot = slot;
                if !stream.is_cancelled() {
                    handler(&name, payload, stream);
                }
            });
    }
}

struct SocketDeadline {
    stop: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}
impl SocketDeadline {
    fn new(sock: &UnixStream, timeout: Duration) -> std::io::Result<Self> {
        let sock = sock.try_clone()?;
        let (stop, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("sugarbun-call-deadline".into())
            .spawn(move || {
                if rx.recv_timeout(timeout) == Err(mpsc::RecvTimeoutError::Timeout) {
                    let _ = sock.shutdown(std::net::Shutdown::Both);
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}
impl Drop for SocketDeadline {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct CallLifetime(Arc<AtomicBool>);
impl Drop for CallLifetime {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The answer to one host call. Send it once.
pub struct HostReply {
    id: u32,
    deadline: Instant,
    active: Arc<AtomicBool>,
    tx: Option<mpsc::SyncSender<Event>>,
}

impl HostReply {
    /// Wall-clock deadline for cooperative host operations.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }
    /// True after timeout or any normal/error end of the guest call. Check
    /// before side effects, but use application-level transactions/idempotency
    /// for races between checking this flag and committing an operation.
    pub fn is_cancelled(&self) -> bool {
        !self.active.load(Ordering::SeqCst) || Instant::now() >= self.deadline
    }

    /// The value (any JSON) or an error message, which the guest's promise
    /// rejects with.
    pub fn send(self, result: std::result::Result<serde_json::Value, String>) {
        self.answer(result.map(|v| (v, Vec::new())));
    }

    /// The value plus a binary attachment, or an error message. Only
    /// `sugarbun.hostCallBytes` receives the bytes; a plain `hostCall`
    /// rejects an answer that carries any. JSON and bytes together must fit
    /// the body cap.
    pub fn send_bytes(self, result: std::result::Result<(serde_json::Value, Vec<u8>), String>) {
        self.answer(result);
    }

    fn answer(mut self, result: HostAnswer) {
        if self.is_cancelled() {
            self.tx.take();
            return;
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(Event::Host {
                id: self.id,
                result,
            });
        }
    }
}

/// Outgoing credit of one stream: how many more chunks the host may send to
/// the guest, and whether the stream can still take any.
struct StreamCredit {
    /// The credit, and why the stream takes no more chunks once it does not.
    state: Mutex<(u32, Option<&'static str>)>,
    changed: std::sync::Condvar,
}
impl StreamCredit {
    fn new() -> Self {
        StreamCredit {
            state: Mutex::new((protocol::STREAM_WINDOW, None)),
            changed: std::sync::Condvar::new(),
        }
    }
    /// Returns false when the credit would pass the window.
    fn add(&self, n: u32) -> bool {
        let mut st = self.state.lock().unwrap();
        let total = st.0.saturating_add(n);
        if total > protocol::STREAM_WINDOW {
            return false;
        }
        st.0 = total;
        self.changed.notify_all();
        true
    }
    /// Fail later sends with `why`. The first reason given stays.
    fn close(&self, why: &'static str) {
        self.state.lock().unwrap().1.get_or_insert(why);
        self.changed.notify_all();
    }
}

const GUEST_ABORTED: &str = "the guest aborted the stream";
const HOST_ANSWERED: &str = "the host already answered the stream";
const CALL_ENDED: &str = "the call ended";

/// What a guest wrote on a stream, as the host reads it.
enum StreamIn {
    Chunk(Vec<u8>),
    End,
}

/// One of a warm worker's [`protocol::MAX_STREAMS_IN_FLIGHT`] stream
/// slots, given back when the last holder drops it: the [`HostStream`], and
/// for [`HostExecutor`] the thread running its handler.
struct StreamSlot(Arc<AtomicUsize>);
impl StreamSlot {
    /// One of the worker's slots, or `None` when all are held.
    fn take(slots: &Arc<AtomicUsize>) -> Option<Arc<StreamSlot>> {
        slots
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < protocol::MAX_STREAMS_IN_FLIGHT).then_some(n + 1)
            })
            .ok()?;
        Some(Arc::new(StreamSlot(slots.clone())))
    }
}
impl Drop for StreamSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The supervisor's side of one open stream.
struct LiveStream {
    tx: mpsc::SyncSender<StreamIn>,
    credit: Arc<StreamCredit>,
    /// Chunks the guest wrote that the host has not read yet: the guest's
    /// spent credit. More than [`protocol::STREAM_WINDOW`] breaks the
    /// protocol.
    unread: Arc<AtomicU32>,
    ended: bool,
}

/// The host's end of one `sugarbun.hostStream`. It is `Send + Sync`, so one
/// thread can read while another writes. Answer it once with
/// [`finish`](Self::finish); dropping it unanswered rejects the guest's
/// `result`.
pub struct HostStream {
    id: u32,
    rx: Mutex<mpsc::Receiver<StreamIn>>,
    input_done: AtomicBool,
    credit: Arc<StreamCredit>,
    unread: Arc<AtomicU32>,
    writer: Arc<Mutex<Channel>>,
    reply: Mutex<Option<HostReply>>,
    deadline: Instant,
    active: Arc<AtomicBool>,
    slot: Arc<StreamSlot>,
}

/// How long a blocked stream read or write waits before it checks for
/// cancellation again.
const STREAM_POLL: Duration = Duration::from_millis(50);

impl HostStream {
    /// Wall-clock deadline of the guest call.
    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    /// True after timeout or any end of the guest call.
    pub fn is_cancelled(&self) -> bool {
        !self.active.load(Ordering::SeqCst) || Instant::now() >= self.deadline
    }

    /// True once [`finish`](Self::finish) has answered the stream.
    pub fn is_finished(&self) -> bool {
        self.reply.lock().unwrap().is_none()
    }

    /// The next chunk the guest wrote, blocking until one arrives.
    /// `Ok(None)` once the guest closed its writable side. An error when the
    /// guest aborted the stream, or the call ended or timed out. Each chunk
    /// read returns one credit to the guest, so a host that stops reading
    /// stops the guest's writes.
    pub fn recv(&self) -> std::result::Result<Option<Vec<u8>>, String> {
        if self.input_done.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let rx = self.rx.lock().unwrap();
        loop {
            if self.is_cancelled() {
                return Err(CALL_ENDED.into());
            }
            let left = self.deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left.min(STREAM_POLL)) {
                Ok(StreamIn::Chunk(chunk)) => {
                    // Before the credit goes out, so the guest's next chunk
                    // never finds this one still counted.
                    self.unread.fetch_sub(1, Ordering::SeqCst);
                    let _ = protocol::write_frame(
                        &mut *self.writer.lock().unwrap(),
                        &ParentMsg::StreamCredit { id: self.id, n: 1 },
                        &[],
                    );
                    return Ok(Some(chunk));
                }
                Ok(StreamIn::End) => {
                    self.input_done.store(true, Ordering::SeqCst);
                    return Ok(None);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(if self.is_cancelled() {
                        CALL_ENDED.into()
                    } else if self.is_finished() {
                        HOST_ANSWERED.into()
                    } else {
                        GUEST_ABORTED.into()
                    });
                }
            }
        }
    }

    /// Send bytes to the guest's readable side, split into chunks of at
    /// most [`protocol::STREAM_CHUNK`]. Blocks while the guest has not read
    /// enough of what was already sent. An error when the guest aborted or
    /// cancelled the stream, or the call ended or timed out.
    pub fn send(&self, data: &[u8]) -> std::result::Result<(), String> {
        for chunk in data.chunks(protocol::STREAM_CHUNK) {
            {
                let mut st = self.credit.state.lock().unwrap();
                loop {
                    if self.is_cancelled() {
                        return Err(CALL_ENDED.into());
                    }
                    if let Some(why) = st.1 {
                        return Err(why.into());
                    }
                    if st.0 > 0 {
                        st.0 -= 1;
                        break;
                    }
                    let left = self.deadline.saturating_duration_since(Instant::now());
                    st = self
                        .credit
                        .changed
                        .wait_timeout(st, left.min(STREAM_POLL))
                        .unwrap()
                        .0;
                }
            }
            protocol::write_frame(
                &mut *self.writer.lock().unwrap(),
                &ParentMsg::StreamChunk { id: self.id },
                chunk,
            )
            .map_err(|e| format!("the channel to the worker failed: {e}"))?;
        }
        Ok(())
    }

    /// Answer the stream. The guest's `result` settles with this; its
    /// readable side ends after the chunks already sent. Later calls are
    /// ignored, and so are later sends.
    pub fn finish(&self, result: std::result::Result<serde_json::Value, String>) {
        if let Some(reply) = self.reply.lock().unwrap().take() {
            self.credit.close(HOST_ANSWERED);
            reply.send(result);
        }
    }
}

impl Drop for HostReply {
    fn drop(&mut self) {
        if self.is_cancelled() {
            self.tx.take();
            return;
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(Event::Host {
                id: self.id,
                result: Err("the host did not answer".into()),
            });
        }
    }
}

struct Bound {
    hash: String,
    tools: Option<Vec<ToolPreview>>,
    /// The grants given at load; a call's overrides apply on top.
    grants: Grants,
}

pub struct WarmWorker {
    pid: libc::pid_t,
    sock: UnixStream,
    writer: Arc<Mutex<Channel>>,
    frames: mpsc::Receiver<Event>,
    /// Body bytes of the frames waiting in `frames`, against
    /// [`queue_budget`].
    queued: Arc<AtomicUsize>,
    /// Stream slots held by live [`HostStream`]s and their handlers, which
    /// can outlast the call that opened them.
    stream_slots: Arc<AtomicUsize>,
    events: mpsc::SyncSender<Event>,
    exited: mpsc::Receiver<()>,
    threads: Vec<thread::JoinHandle<()>>,
    worker_stderr: Arc<Mutex<HeadTail>>,
    #[cfg(target_os = "linux")]
    leaf: Option<crate::cgroup::Leaf>,
    mem_exceeded: Arc<AtomicBool>,
    watch_done: Arc<AtomicBool>,
    memory_limit: MemoryLimit,
    options: WorkerOptions,
    bound: Option<Bound>,
    /// Why the worker is gone, once it is.
    dead: Option<String>,
    reaped: bool,
    next_call: u64,
}

/// How many frames may wait between the reader thread and the call loop:
/// the usual requests, plus a full window of chunks and an end on every
/// stream a call may have open.
#[cfg(not(target_os = "android"))]
fn queue_frames() -> usize {
    16 + protocol::MAX_STREAMS_IN_FLIGHT * (protocol::STREAM_WINDOW as usize + 1)
}

/// How many body bytes may wait in that queue. Only stream chunks were added
/// to the frame count above, and their bodies are at most
/// [`protocol::STREAM_CHUNK`], so the budget is sixteen full frames plus
/// those chunks. A worker that sends more than this without the parent
/// reading it (between calls, say) is killed rather than buffered.
#[cfg(not(target_os = "android"))]
fn queue_budget(max_frame: usize) -> usize {
    16usize.saturating_mul(max_frame).saturating_add(
        protocol::MAX_STREAMS_IN_FLIGHT * protocol::STREAM_WINDOW as usize * protocol::STREAM_CHUNK,
    )
}

fn worker_exe(options: &WorkerOptions) -> Result<PathBuf> {
    if let Some(p) = &options.worker_exe {
        return Ok(p.clone());
    }
    if let Some(p) = std::env::var_os("SUGARBUN_CLI") {
        return Ok(PathBuf::from(p));
    }
    std::env::current_exe()
        .map_err(|e| Error::Sandbox(format!("locating the sugarbun binary: {e}")))
}

impl WarmWorker {
    /// The next event from the reader thread or a host answer. A frame's
    /// body leaves the queue's byte budget here.
    fn recv_event(&self, timeout: Duration) -> std::result::Result<Event, mpsc::RecvTimeoutError> {
        let event = self.frames.recv_timeout(timeout)?;
        if let Event::Frame(_, body) = &event {
            self.queued.fetch_sub(body.len(), Ordering::SeqCst);
        }
        Ok(event)
    }

    /// Start a worker process. It holds no bundle until [`load`](Self::load).
    /// Android has no worker subprocess; this returns [`Error::Sandbox`].
    #[cfg(target_os = "android")]
    pub fn spawn(options: WorkerOptions) -> Result<WarmWorker> {
        let _ = options;
        Err(Error::Sandbox(
            "warm workers are a subprocess, and the Android build does not include one; \
call sugarbun_eval or sugarbun_run_export, which run in-process"
                .into(),
        ))
    }

    /// Start a worker process. It holds no bundle until [`load`](Self::load).
    #[cfg(not(target_os = "android"))]
    pub fn spawn(options: WorkerOptions) -> Result<WarmWorker> {
        let limits = &options.limits;
        if limits.memory_mb == 0 || limits.cpus == 0 {
            return Err(Error::Usage("limits must be positive".into()));
        }
        limits.check_mib_caps()?;
        if options.max_stdout_bytes < 16 || options.max_stderr_bytes < 16 {
            return Err(Error::Usage(
                "the stdout and stderr caps must be at least 16 bytes".into(),
            ));
        }
        let exe = worker_exe(&options)?;
        let (parent_sock, child_sock) = channel_pair()?;
        parent_sock.set_write_timeout(Some(Duration::from_millis(100)))?;
        let memory_limit = crate::supervisor::memory_limit();
        #[cfg(target_os = "linux")]
        let leaf = match memory_limit {
            MemoryLimit::Cgroup => Some(crate::cgroup::Leaf::create(limits)?),
            _ => None,
        };
        #[cfg(target_os = "linux")]
        let (procs, leaf_path) = (
            leaf.as_ref().map(|l| l.procs.clone()),
            leaf.as_ref().map(|l| l.path().to_path_buf()),
        );

        // The spawning thread waits for the worker to exit. It must outlive
        // the worker: PR_SET_PDEATHSIG fires when the forking thread exits.
        type Spawned = Result<(
            libc::pid_t,
            std::process::ChildStdout,
            std::process::ChildStderr,
        )>;
        let (spawned_tx, spawned_rx) = mpsc::channel::<Spawned>();
        let (exited_tx, exited_rx) = mpsc::channel::<()>();
        let spawner = thread::Builder::new()
            .name("sugarbun-warm-wait".into())
            .spawn(move || {
                let mut cmd = worker_command(
                    &exe,
                    child_sock.as_raw_fd(),
                    #[cfg(target_os = "linux")]
                    procs,
                    None,
                );
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = spawned_tx.send(Err(spawn_error(
                            e,
                            #[cfg(target_os = "linux")]
                            leaf_path.as_deref(),
                            &exe,
                        )));
                        return;
                    }
                };
                drop(child_sock);
                let pid = child.id() as libc::pid_t;
                let out = child.stdout.take().expect("stdout is piped");
                let err = child.stderr.take().expect("stderr is piped");
                // Reaped with wait4 by the owner, never by `Child`.
                std::mem::forget(child);
                ACTIVE.lock().unwrap().push(pid);
                let _ = spawned_tx.send(Ok((pid, out, err)));
                loop {
                    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
                    let r = unsafe {
                        libc::waitid(
                            libc::P_PID,
                            pid as libc::id_t,
                            &mut info,
                            libc::WEXITED | libc::WNOWAIT,
                        )
                    };
                    if r == 0
                        || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
                    {
                        break;
                    }
                }
                let _ = exited_tx.send(());
            })
            .map_err(|e| Error::Sandbox(format!("starting the worker thread: {e}")))?;
        let (pid, mut stdout, mut stderr) = match spawned_rx.recv() {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                let _ = spawner.join();
                return Err(e);
            }
            Err(_) => {
                let _ = spawner.join();
                return Err(Error::Sandbox("the worker thread died".into()));
            }
        };
        let mut threads = vec![spawner];

        // A warm worker writes nothing on stdout; drain it anyway so it can
        // never block.
        threads.push(thread::spawn(move || {
            let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        }));
        let worker_stderr = Arc::new(Mutex::new(HeadTail::new(WORKER_STDERR)));
        let tail = worker_stderr.clone();
        threads.push(thread::spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match stderr.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        tail.lock().unwrap().push(&buf[..n]);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }));

        let max_body = limits.max_body_bytes();
        let max_frame = max_body.max(
            options
                .max_stdout_bytes
                .saturating_add(options.max_stderr_bytes)
                .saturating_add(4096),
        ) + HEADER_BUDGET;
        let mut reader = parent_sock
            .try_clone()
            .map_err(|e| Error::Sandbox(e.to_string()))?;
        // Room for the usual requests plus a full window of chunks (and an
        // end) on every stream a call may have open. A reader that still
        // finds this full, or finds the bodies already queued over their byte
        // budget, is facing a flood and kills the worker.
        let (frames_tx, frames_rx) = mpsc::sync_channel::<Event>(queue_frames());
        let queued = Arc::new(AtomicUsize::new(0));
        let budget = queue_budget(max_frame);
        let charged = queued.clone();
        let events = frames_tx.clone();
        threads.push(thread::spawn(move || {
            loop {
                match protocol::read_frame_capped::<_, WorkerMsg>(
                    &mut reader,
                    max_frame,
                    WorkerMsg::fixed_body_cap,
                ) {
                    Ok(Some((msg, body))) => {
                        let n = body.len();
                        let over = charged.fetch_add(n, Ordering::SeqCst) + n > budget;
                        if over || frames_tx.try_send(Event::Frame(msg, body)).is_err() {
                            // The reader owns this live worker until it exits;
                            // queue saturation is a hostile protocol failure.
                            charged.fetch_sub(n, Ordering::SeqCst);
                            unsafe {
                                libc::kill(-pid, libc::SIGKILL);
                            }
                            let _ = reader.shutdown(std::net::Shutdown::Both);
                            return;
                        }
                    }
                    Ok(None) | Err(FrameError::Io(_)) => {
                        let _ = frames_tx.try_send(Event::Closed);
                        return;
                    }
                    Err(e) => {
                        let _ = frames_tx.try_send(Event::Broken(e.to_string()));
                        return;
                    }
                }
            }
        }));

        let (mem_exceeded, watch_done) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        if memory_limit != MemoryLimit::Cgroup {
            let (exceeded, done) = (mem_exceeded.clone(), watch_done.clone());
            let cap = limits.memory_mb.saturating_mul(1024 * 1024);
            threads.push(thread::spawn(move || {
                crate::supervisor::watch_memory(pid, cap, &exceeded, &done)
            }));
        }

        let writer = Arc::new(Mutex::new(Channel(
            parent_sock
                .try_clone()
                .map_err(|e| Error::Sandbox(e.to_string()))?,
        )));
        let mut w = WarmWorker {
            pid,
            sock: parent_sock,
            writer,
            frames: frames_rx,
            queued,
            stream_slots: Arc::new(AtomicUsize::new(0)),
            events,
            exited: exited_rx,
            threads,
            worker_stderr,
            #[cfg(target_os = "linux")]
            leaf,
            mem_exceeded,
            watch_done,
            memory_limit,
            options,
            bound: None,
            dead: None,
            reaped: false,
            next_call: 1,
        };
        let init = Init {
            mode: Mode::Warm,
            code: String::new(),
            source_url: String::new(),
            source_map: None,
            args: None,
            export: None,
            env: vec![],
            read_prefixes: vec![],
            max_body,
            stateful: w.options.stateful,
        };
        let sent = protocol::write_frame(&mut *w.writer.lock().unwrap(), &init, &[]);
        if let Err(e) = sent {
            let msg = format!("sending the init frame: {e}");
            w.kill(msg.clone());
            return Err(Error::Sandbox(msg));
        }
        match w.recv_event(LOAD_TIMEOUT) {
            Ok(Event::Frame(WorkerMsg::Ready {}, body)) if body.is_empty() => Ok(w),
            Ok(Event::Frame(WorkerMsg::StartupFailed { message }, _)) => {
                w.kill(message.clone());
                Err(Error::Sandbox(message))
            }
            _ => {
                w.kill("worker did not complete confinement startup".into());
                Err(Error::Sandbox(w.death_reason(
                    "worker did not complete confinement startup",
                )))
            }
        }
    }

    /// The worker's process id (also its process group).
    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    /// Which memory cap applies to this worker.
    pub fn memory_limit(&self) -> MemoryLimit {
        self.memory_limit
    }

    /// False once the worker has been killed or has died.
    pub fn alive(&self) -> bool {
        self.dead.is_none()
    }

    /// The hash of the bundle this worker is bound to.
    pub fn bundle_hash(&self) -> Option<&str> {
        self.bound.as_ref().map(|b| b.hash.as_str())
    }

    /// The tools of the bound bundle (empty for a default-export bundle).
    pub fn tools(&self) -> &[ToolPreview] {
        self.bound
            .as_ref()
            .and_then(|b| b.tools.as_deref())
            .unwrap_or(&[])
    }

    fn gone(&self) -> Option<Error> {
        self.dead
            .as_ref()
            .map(|why| Error::Sandbox(format!("the worker is gone ({why}); spawn a new one")))
    }

    /// Bind the worker to a bundle (toolkit or default-export module), with
    /// the grants every call gets unless it overrides them. Nothing in the
    /// bundle grants anything. Loading the bundle it is already bound to again
    /// only replaces the grants; any other bundle is refused. Replacement
    /// affects new broker admissions, not reads already authorized by an earlier
    /// call or bytes the worker already holds. Even after a forged early result,
    /// a native-compromised worker may receive such an in-flight read's reply.
    pub fn load(&mut self, artifact: &BundleArtifact, grants: &Grants) -> Result<()> {
        if let Some(e) = self.gone() {
            return Err(e);
        }
        let tools = artifact.tools.clone();
        grants.canonical_read_prefixes()?;
        grants.canonical_write_grants()?;
        net::Client::new(grants).map_err(Error::Usage)?;
        if let Some(b) = &mut self.bound {
            if b.hash == artifact.hash {
                b.grants = grants.clone();
                return Ok(());
            }
            return Err(Error::Usage(format!(
                "this worker is bound to bundle {}; spawn a new worker for {}",
                b.hash, artifact.hash
            )));
        }
        crate::prepare::check_script(&artifact.code, artifact.source_map.as_deref(), &mut |_| {})?;
        let msg = ParentMsg::Load {
            hash: artifact.hash.clone(),
            source_url: crate::prepare::BUNDLE_URL.into(),
            source_map: artifact.source_map.clone(),
        };
        let sent = protocol::write_frame(
            &mut *self.writer.lock().unwrap(),
            &msg,
            artifact.code.as_bytes(),
        );
        if let Err(e) = sent {
            let why = format!("sending the bundle failed: {e}");
            self.kill(why.clone());
            return Err(Error::Sandbox(why));
        }
        let deadline = Instant::now() + LOAD_TIMEOUT;
        let event = loop {
            match self.recv_event(deadline.saturating_duration_since(Instant::now())) {
                // A late host answer from an earlier call.
                Ok(Event::Host { .. }) => continue,
                other => break other,
            }
        };
        match event {
            Ok(Event::Frame(WorkerMsg::Loaded { hash, error }, _)) if hash == artifact.hash => {
                if let Some(e) = error {
                    return Err(Error::Usage(e));
                }
                self.bound = Some(Bound {
                    hash: artifact.hash.clone(),
                    tools,
                    grants: grants.clone(),
                });
                Ok(())
            }
            Ok(Event::Closed) => {
                let why = self.death_reason("it exited while loading the bundle");
                self.kill(why);
                Err(self.gone().unwrap())
            }
            Ok(_) => {
                self.kill("it sent an unexpected frame".into());
                Err(self.gone().unwrap())
            }
            Err(_) => {
                let why = self.death_reason("it did not acknowledge the bundle");
                self.kill(why);
                Err(self.gone().unwrap())
            }
        }
    }

    /// [`crate::load_toolkit`] (with the embedder's virtual `modules` when
    /// `path` is source) then [`load`](Self::load).
    pub fn load_path(
        &mut self,
        path: &Path,
        grants: &Grants,
        modules: &[(String, String)],
    ) -> Result<BundleArtifact> {
        let a = crate::load_toolkit(path, modules, &mut |_| {})?;
        self.load(&a, grants)?;
        Ok(a)
    }

    /// Call one export of the bound toolkit bundle. `args` is a JSON object of
    /// named arguments. The call's grants are the load-time grants with
    /// `overrides` applied. `host` answers the guest's `sugarbun.hostCall`;
    /// without one, host calls fail. A call past `timeout`, host calls
    /// included, kills the worker.
    pub fn call(
        &mut self,
        export: &str,
        args: &serde_json::Value,
        overrides: &GrantOverrides,
        timeout: Duration,
        host: Option<&mut dyn HostHandler>,
    ) -> std::result::Result<CallOutput, CallError> {
        if let Some(e) = self.gone() {
            return Err(CallError {
                error: e,
                stderr: vec![],
                worker_alive: false,
            });
        }
        let bound = self
            .bound
            .as_ref()
            .ok_or_else(|| Error::Usage("load a bundle before calling it".into()))?;
        let tools = bound.tools.as_deref().ok_or_else(|| {
            Error::Usage(
                "this bundle has no named tool exports; call its default export without \"export\""
                    .into(),
            )
        })?;
        let tool = tools
            .iter()
            .find(|t| t.export_name == export)
            .ok_or_else(|| crate::no_such_tool(export, tools))?;
        let call_args = toolkit::map_args(tool, args)?;
        self.call_inner(Some(export), Some(call_args), overrides, timeout, host)
    }

    /// Call the default export of the bound default-export bundle with a
    /// single JSON argument (or none when `args` is `None`).
    pub fn call_default(
        &mut self,
        args: Option<&serde_json::Value>,
        overrides: &GrantOverrides,
        timeout: Duration,
        host: Option<&mut dyn HostHandler>,
    ) -> std::result::Result<CallOutput, CallError> {
        if let Some(e) = self.gone() {
            return Err(CallError {
                error: e,
                stderr: vec![],
                worker_alive: false,
            });
        }
        let bound = self
            .bound
            .as_ref()
            .ok_or_else(|| Error::Usage("load a bundle before calling it".into()))?;
        if bound.tools.is_some() {
            return Err(Error::Usage("call needs \"export\"".into()).into());
        }
        let call_args = args.map(|v| v.to_string());
        self.call_inner(None, call_args, overrides, timeout, host)
    }

    fn call_inner(
        &mut self,
        export: Option<&str>,
        call_args: Option<String>,
        overrides: &GrantOverrides,
        timeout: Duration,
        mut host: Option<&mut dyn HostHandler>,
    ) -> std::result::Result<CallOutput, CallError> {
        if timeout.is_zero() {
            return Err(Error::Usage("the timeout must be positive".into()).into());
        }
        let bound = self
            .bound
            .as_ref()
            .ok_or_else(|| Error::Usage("load a bundle before calling it".into()))?;
        let grants = overrides.apply(&bound.grants);
        let prefixes = grants.canonical_read_prefixes()?;
        let write_grants = grants.canonical_write_grants()?;
        let env = grants
            .env_names
            .iter()
            .map(|n| (n.clone(), std::env::var(n).ok()))
            .collect();
        let client = net::Client::new(&grants).map_err(Error::Usage)?;
        let max_body = self.options.limits.max_body_bytes();
        let call = self.next_call;
        self.next_call += 1;
        let msg = ParentMsg::Call {
            call,
            export: export.map(str::to_string),
            args: call_args,
            env,
            read_prefixes: prefixes
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            max_body,
            max_stdout: self.options.max_stdout_bytes,
            max_stderr: self.options.max_stderr_bytes,
        };

        let started = Instant::now();
        let deadline = started + timeout;
        let lifetime = CallLifetime(Arc::new(AtomicBool::new(true)));
        let _socket_deadline = SocketDeadline::new(&self.sock, timeout).map_err(Error::Io)?;
        let sent = protocol::write_frame(&mut *self.writer.lock().unwrap(), &msg, &[]);
        if let Err(e) = sent {
            let why = self.death_reason(&format!("sending the call failed: {e}"));
            return Err(self.fail_dead(why));
        }
        let write_scope = Arc::new(crate::fs_write::WriteScope {
            grants: write_grants,
            read_prefixes: prefixes.clone(),
            max_file_bytes: max_body,
            budget: crate::fs_write::WriteBudget::new(self.options.limits.max_write_bytes()),
        });
        let mut server = FetchServer::new(self.writer.clone(), grants, client, deadline, max_body);
        let mut host_calls: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut streams: std::collections::HashMap<u32, LiveStream> =
            std::collections::HashMap::new();
        // Every stream id until the host answers it, with or without a
        // handler: what MAX_STREAMS_IN_FLIGHT counts.
        let mut open_streams: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let outcome = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            // recv_timeout(0) can still receive queued frames. Do not let an
            // endless stream of replies postpone the deadline.
            let event = if left.is_zero() {
                Err(mpsc::RecvTimeoutError::Timeout)
            } else {
                self.recv_event(left)
            };
            match event {
                Ok(Event::Frame(WorkerMsg::Read { id, path }, _)) => {
                    if !crate::supervisor::serve_read(
                        self.writer.clone(),
                        id,
                        path,
                        prefixes.clone(),
                        max_body,
                        deadline,
                    ) {
                        break Err("file read capacity exhausted".to_string());
                    }
                }
                Ok(Event::Frame(WorkerMsg::Write { id, path, op }, body)) => {
                    if !crate::supervisor::serve_write(
                        self.writer.clone(),
                        id,
                        op,
                        path,
                        body,
                        write_scope.clone(),
                        deadline,
                    ) {
                        break Err("file task capacity exhausted".to_string());
                    }
                }
                Ok(Event::Frame(WorkerMsg::HostCall { id, name, bin }, mut body)) => {
                    if host_calls.len() >= protocol::MAX_HOST_CALLS_IN_FLIGHT
                        || name.len() > protocol::MAX_HOST_CALL_NAME
                    {
                        break Err("host-call admission budget exceeded".into());
                    }
                    if bin > body.len() {
                        break Err("a host call is shorter than its bytes".into());
                    }
                    if !host_calls.insert(id) {
                        break Err("it reused a live host call id".to_string());
                    }
                    let bytes = body.split_off(body.len() - bin);
                    let reply = HostReply {
                        id,
                        deadline,
                        active: lifetime.0.clone(),
                        tx: Some(self.events.clone()),
                    };
                    match (serde_json::from_slice(&body), host.as_deref_mut()) {
                        (Err(_), _) => reply.send(Err("the host call payload is not JSON".into())),
                        (Ok(_), None) => {
                            reply.send(Err(format!("no host handler for host call {name:?}")))
                        }
                        (Ok(payload), Some(h)) if bin > 0 => {
                            h.call_bytes(&name, payload, bytes, reply)
                        }
                        (Ok(payload), Some(h)) => h.call(&name, payload, reply),
                    }
                }
                Ok(Event::Frame(WorkerMsg::StreamOpen { id, name }, body)) => {
                    if host_calls.len() >= protocol::MAX_HOST_CALLS_IN_FLIGHT
                        || name.len() > protocol::MAX_HOST_CALL_NAME
                    {
                        break Err("host-call admission budget exceeded".into());
                    }
                    // The worker refuses a third stream itself; one that
                    // sends it anyway is hostile.
                    if open_streams.len() >= protocol::MAX_STREAMS_IN_FLIGHT {
                        break Err("host-stream admission budget exceeded".into());
                    }
                    if !host_calls.insert(id) {
                        break Err("it reused a live host call id".to_string());
                    }
                    open_streams.insert(id);
                    let reply = HostReply {
                        id,
                        deadline,
                        active: lifetime.0.clone(),
                        tx: Some(self.events.clone()),
                    };
                    match (serde_json::from_slice(&body), host.as_deref_mut()) {
                        (Err(_), _) => {
                            reply.send(Err("the host stream payload is not JSON".into()))
                        }
                        (Ok(_), None) => {
                            reply.send(Err(format!("no host handler for host stream {name:?}")))
                        }
                        (Ok(payload), Some(h)) => 'open: {
                            // Handlers of this worker's earlier streams that
                            // have not returned still hold its slots. Refuse
                            // the stream: only a handler that outlives its
                            // call leaves this worker short of slots.
                            let Some(slot) = StreamSlot::take(&self.stream_slots) else {
                                reply.send(Err(format!(
                                    "host stream capacity exhausted (this worker's {} stream \
                                     handlers have not returned)",
                                    protocol::MAX_STREAMS_IN_FLIGHT
                                )));
                                break 'open;
                            };
                            // Room for a full window of chunks plus the end.
                            let (tx, rx) = mpsc::sync_channel(protocol::STREAM_WINDOW as usize + 1);
                            let credit = Arc::new(StreamCredit::new());
                            let unread = Arc::new(AtomicU32::new(0));
                            streams.insert(
                                id,
                                LiveStream {
                                    tx,
                                    credit: credit.clone(),
                                    unread: unread.clone(),
                                    ended: false,
                                },
                            );
                            h.stream(
                                &name,
                                payload,
                                HostStream {
                                    id,
                                    rx: Mutex::new(rx),
                                    input_done: AtomicBool::new(false),
                                    credit,
                                    unread,
                                    writer: self.writer.clone(),
                                    reply: Mutex::new(Some(reply)),
                                    deadline,
                                    active: lifetime.0.clone(),
                                    slot,
                                },
                            );
                        }
                    }
                }
                Ok(Event::Frame(WorkerMsg::StreamChunk { id }, body)) => {
                    if body.len() > protocol::STREAM_CHUNK {
                        break Err("it sent a stream chunk over the chunk size".into());
                    }
                    // A stream the host already answered or the guest
                    // aborted: the chunk raced the end and is dropped.
                    if let Some(ls) = streams.get(&id) {
                        if ls.ended {
                            break Err("it wrote to a stream after closing it".into());
                        }
                        // Counted even when the host dropped its end: the
                        // guest gets no credit back for those chunks.
                        if ls.unread.fetch_add(1, Ordering::SeqCst) >= protocol::STREAM_WINDOW {
                            break Err("it wrote past its stream credit".into());
                        }
                        match ls.tx.try_send(StreamIn::Chunk(body)) {
                            Ok(()) | Err(mpsc::TrySendError::Disconnected(_)) => {}
                            Err(mpsc::TrySendError::Full(_)) => {
                                break Err("it wrote past its stream credit".into());
                            }
                        }
                    }
                }
                Ok(Event::Frame(WorkerMsg::StreamEnd { id }, _)) => {
                    if let Some(ls) = streams.get_mut(&id)
                        && !ls.ended
                    {
                        ls.ended = true;
                        match ls.tx.try_send(StreamIn::End) {
                            Ok(()) | Err(mpsc::TrySendError::Disconnected(_)) => {}
                            Err(mpsc::TrySendError::Full(_)) => {
                                break Err("it wrote past its stream credit".into());
                            }
                        }
                    }
                }
                Ok(Event::Frame(WorkerMsg::StreamAbort { id }, _)) => {
                    // Dropping the sender ends the host's reads with an
                    // error; closing the credit ends its writes. The host
                    // still answers, which settles the guest's `result`.
                    if let Some(ls) = streams.remove(&id) {
                        ls.credit.close(GUEST_ABORTED);
                    }
                }
                Ok(Event::Frame(WorkerMsg::StreamCredit { id, n }, _)) => {
                    if let Some(ls) = streams.get(&id)
                        && !ls.credit.add(n)
                    {
                        break Err("it granted more stream credit than the window".into());
                    }
                }
                Ok(Event::Host { id, result }) => {
                    if !host_calls.remove(&id) {
                        continue;
                    }
                    open_streams.remove(&id);
                    if let Some(ls) = streams.remove(&id) {
                        ls.credit.close(HOST_ANSWERED);
                    }
                    let (ok, bin, body) = match result {
                        Ok((v, bytes)) => {
                            let mut body = v.to_string().into_bytes();
                            let size = body.len() + bytes.len();
                            if size > max_body {
                                (
                                    false,
                                    0,
                                    format!(
                                        "the host's answer is {size} bytes; the cap is {max_body} (max_body_mb)"
                                    )
                                    .into_bytes(),
                                )
                            } else {
                                body.extend_from_slice(&bytes);
                                (true, bytes.len(), body)
                            }
                        }
                        Err(m) => (false, 0, m.into_bytes()),
                    };
                    let _ = protocol::write_frame(
                        &mut *self.writer.lock().unwrap(),
                        &ParentMsg::HostResult { id, ok, bin },
                        &body,
                    );
                }
                Ok(Event::Frame(
                    WorkerMsg::Fetch {
                        id,
                        method,
                        url,
                        headers,
                    },
                    body,
                )) => {
                    if !server.fetch(id, method, url, headers, body) {
                        break Err("it reused a live fetch id".to_string());
                    }
                }
                Ok(Event::Frame(WorkerMsg::Abort { id }, _)) => server.abort(id),
                Ok(Event::Frame(
                    WorkerMsg::Result {
                        call: c,
                        status,
                        value_len,
                    },
                    body,
                )) if c == call && value_len <= body.len() => break Ok((status, value_len, body)),
                Ok(Event::Frame(..)) => break Err("it sent an unexpected frame".to_string()),
                Ok(Event::Broken(e)) => break Err(format!("it sent a broken frame: {e}")),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.kill("a call hit its wall-clock limit".into());
                    server.finish();
                    return Err(CallError {
                        error: Error::Limit(LimitKind::Timeout),
                        stderr: vec![],
                        worker_alive: false,
                    });
                }
                Ok(Event::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    if Instant::now() >= deadline {
                        self.kill("a call hit its wall-clock limit".into());
                        server.finish();
                        return Err(CallError {
                            error: Error::Limit(crate::LimitKind::Timeout),
                            stderr: vec![],
                            worker_alive: false,
                        });
                    }
                    let why = self.death_reason("it exited during a call");
                    let error = self.fail_dead(why);
                    server.finish();
                    return Err(error);
                }
            }
        };
        for (_, ls) in streams.drain() {
            ls.credit.close(CALL_ENDED);
        }
        if outcome.is_err() {
            self.kill("invalid worker protocol".into());
        }
        server.finish();
        let wall = started.elapsed();
        let (status, value_len, mut body) = match outcome {
            Ok(r) => r,
            Err(why) => {
                self.kill(why.clone());
                return Err(CallError {
                    error: Error::Sandbox(format!("the worker was killed: {why}")),
                    stderr: vec![],
                    worker_alive: false,
                });
            }
        };
        let stderr = body.split_off(value_len);
        let value = body;
        match status {
            CallStatus::Ok => {
                let valid = serde_json::from_slice::<serde::de::IgnoredAny>(&value).is_ok()
                    && value.len() <= self.options.max_stdout_bytes;
                match String::from_utf8(value) {
                    Ok(value_json) if valid => Ok(CallOutput {
                        value_json,
                        stderr,
                        wall,
                    }),
                    _ => {
                        self.kill("it sent a result that is not JSON".into());
                        Err(CallError {
                            error: Error::Sandbox(
                                "the worker sent a result that is not JSON".into(),
                            ),
                            stderr,
                            worker_alive: false,
                        })
                    }
                }
            }
            CallStatus::Guest => Err(CallError {
                error: Error::Guest(String::from_utf8_lossy(&value).trim().to_string()),
                stderr,
                worker_alive: true,
            }),
            CallStatus::Over => Err(CallError {
                error: Error::Limit(LimitKind::Output {
                    limit: self.options.max_stdout_bytes,
                }),
                stderr,
                worker_alive: true,
            }),
            CallStatus::Internal => {
                let why = String::from_utf8_lossy(&value).trim().to_string();
                self.kill(format!("internal error: {why}"));
                Err(CallError {
                    error: Error::Sandbox(why),
                    stderr,
                    worker_alive: false,
                })
            }
        }
    }

    /// Kill and reap the worker after it died or broke during a call, and
    /// say why as precisely as the platform allows.
    fn fail_dead(&mut self, why: String) -> CallError {
        let status = self.kill(why.clone());
        #[cfg(target_os = "linux")]
        let oom = self.mem_exceeded.load(Ordering::SeqCst)
            || self.leaf.as_ref().is_some_and(|l| l.stats().oom_kills > 0);
        #[cfg(target_os = "macos")]
        let oom = self.mem_exceeded.load(Ordering::SeqCst);
        // Android has no worker process, so this path is not a cgroup OOM.
        #[cfg(target_os = "android")]
        let oom = false;
        let error = if oom {
            Error::Limit(LimitKind::Memory)
        } else if status.is_some_and(|s| libc::WIFSIGNALED(s) && libc::WTERMSIG(s) == libc::SIGXCPU)
        {
            Error::Limit(LimitKind::Cpu)
        } else {
            Error::Sandbox(why)
        };
        CallError {
            error,
            stderr: vec![],
            worker_alive: false,
        }
    }

    fn death_reason(&self, what: &str) -> String {
        let tail = self.worker_stderr.lock().unwrap();
        let text = String::from_utf8_lossy(&tail.rest()).trim().to_string();
        if text.is_empty() {
            what.to_string()
        } else {
            format!("{what}: {text}")
        }
    }

    /// SIGKILL the worker's process group and reap it. Returns its wait
    /// status the first time.
    fn kill(&mut self, why: String) -> Option<libc::c_int> {
        if self.dead.is_none() {
            self.dead = Some(why);
        }
        if self.reaped {
            return None;
        }
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
        unsafe { libc::kill(-self.pid, libc::SIGKILL) };
        let _ = self.exited.recv();
        let mut status: libc::c_int = 0;
        loop {
            let r = unsafe { libc::wait4(self.pid, &mut status, 0, std::ptr::null_mut()) };
            if r == self.pid
                || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
            {
                break;
            }
        }
        self.reaped = true;
        ACTIVE.lock().unwrap().retain(|p| *p != self.pid);
        self.watch_done.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        Some(status)
    }

    /// Close the channel (the worker exits on its own when it sees that),
    /// kill its process group, and reap it.
    pub fn close(mut self) {
        self.kill("closed".into());
    }
}

impl Drop for WarmWorker {
    fn drop(&mut self) {
        self.kill("closed".into());
        #[cfg(target_os = "linux")]
        drop(self.leaf.take());
    }
}
