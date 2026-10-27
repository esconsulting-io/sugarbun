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

use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::artifact::BundleArtifact;
use crate::permissions::{Grants, Limits};
use crate::protocol::{
    self, CallStatus, FrameError, HEADER_BUDGET, Init, Mode, ParentMsg, WorkerMsg,
};
use crate::supervisor::{
    ACTIVE, Channel, DEFAULT_MAX_STDERR, DEFAULT_MAX_STDOUT, FetchServer, HeadTail, channel_pair,
    spawn_error, worker_command,
};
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
}

impl Default for WorkerOptions {
    fn default() -> Self {
        WorkerOptions {
            limits: Limits::default(),
            worker_exe: None,
            max_stdout_bytes: DEFAULT_MAX_STDOUT,
            max_stderr_bytes: DEFAULT_MAX_STDERR,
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

type Frame = std::result::Result<(WorkerMsg, Vec<u8>), String>;

struct Bound {
    hash: String,
    tools: Vec<ToolPreview>,
}

pub struct WarmWorker {
    pid: libc::pid_t,
    sock: UnixStream,
    writer: Arc<Mutex<Channel>>,
    frames: mpsc::Receiver<Frame>,
    exited: mpsc::Receiver<()>,
    threads: Vec<thread::JoinHandle<()>>,
    worker_stderr: Arc<Mutex<HeadTail>>,
    #[cfg(target_os = "linux")]
    leaf: Option<crate::cgroup::Leaf>,
    #[cfg(target_os = "macos")]
    mem_exceeded: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    watch_done: Arc<AtomicBool>,
    options: WorkerOptions,
    bound: Option<Bound>,
    /// Why the worker is gone, once it is.
    dead: Option<String>,
    reaped: bool,
    next_call: u64,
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
    /// Start a worker process. It holds no bundle until [`load`](Self::load).
    pub fn spawn(options: WorkerOptions) -> Result<WarmWorker> {
        let limits = &options.limits;
        if limits.memory_mb == 0 || limits.cpus == 0 {
            return Err(Error::Usage("limits must be positive".into()));
        }
        if limits.max_body_mb == 0 || limits.max_body_mb > crate::permissions::MAX_BODY_MB_LIMIT {
            return Err(Error::Usage(format!(
                "the body cap must be between 1 and {} MiB",
                crate::permissions::MAX_BODY_MB_LIMIT
            )));
        }
        if options.max_stdout_bytes < 16 || options.max_stderr_bytes < 16 {
            return Err(Error::Usage(
                "the stdout and stderr caps must be at least 16 bytes".into(),
            ));
        }
        let exe = worker_exe(&options)?;
        let (parent_sock, child_sock) = channel_pair()?;
        #[cfg(target_os = "linux")]
        let leaf = crate::cgroup::Leaf::create(limits)?;
        #[cfg(target_os = "linux")]
        let (procs, leaf_path) = (leaf.procs.clone(), leaf.path().to_path_buf());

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
                    #[cfg(target_os = "macos")]
                    None,
                );
                let mut child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        let _ = spawned_tx.send(Err(spawn_error(
                            e,
                            #[cfg(target_os = "linux")]
                            &leaf_path,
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
        let (frames_tx, frames_rx) = mpsc::channel::<Frame>();
        threads.push(thread::spawn(move || {
            loop {
                match protocol::read_frame::<_, WorkerMsg>(&mut reader, max_frame) {
                    Ok(Some(f)) => {
                        if frames_tx.send(Ok(f)).is_err() {
                            return;
                        }
                    }
                    Ok(None) | Err(FrameError::Io(_)) => return,
                    Err(e) => {
                        let _ = frames_tx.send(Err(e.to_string()));
                        return;
                    }
                }
            }
        }));

        #[cfg(target_os = "macos")]
        let (mem_exceeded, watch_done) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        #[cfg(target_os = "macos")]
        {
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
            exited: exited_rx,
            threads,
            worker_stderr,
            #[cfg(target_os = "linux")]
            leaf: Some(leaf),
            #[cfg(target_os = "macos")]
            mem_exceeded,
            #[cfg(target_os = "macos")]
            watch_done,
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
        };
        let sent = protocol::write_frame(&mut *w.writer.lock().unwrap(), &init, &[]);
        if let Err(e) = sent {
            let msg = format!("sending the init frame: {e}");
            w.kill(msg.clone());
            return Err(Error::Sandbox(msg));
        }
        Ok(w)
    }

    /// The worker's process id (also its process group).
    pub fn pid(&self) -> u32 {
        self.pid as u32
    }

    /// False once the worker has been killed or has died.
    pub fn alive(&self) -> bool {
        self.dead.is_none()
    }

    /// The hash of the bundle this worker is bound to.
    pub fn bundle_hash(&self) -> Option<&str> {
        self.bound.as_ref().map(|b| b.hash.as_str())
    }

    /// The tools of the bound bundle.
    pub fn tools(&self) -> &[ToolPreview] {
        self.bound
            .as_ref()
            .map(|b| b.tools.as_slice())
            .unwrap_or(&[])
    }

    fn gone(&self) -> Option<Error> {
        self.dead
            .as_ref()
            .map(|why| Error::Sandbox(format!("the worker is gone ({why}); spawn a new one")))
    }

    /// Bind the worker to a toolkit bundle. Loading the bundle it is
    /// already bound to again is a no-op; any other bundle is refused.
    pub fn load(&mut self, artifact: &BundleArtifact) -> Result<()> {
        if let Some(e) = self.gone() {
            return Err(e);
        }
        let tools = artifact.tools.clone().ok_or_else(|| {
            Error::Usage(
                "the bundle has no toolkit metadata; bundle it with `sugarbun bundle --toolkit`"
                    .into(),
            )
        })?;
        if let Some(b) = &self.bound {
            if b.hash == artifact.hash {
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
        match self.frames.recv_timeout(LOAD_TIMEOUT) {
            Ok(Ok((WorkerMsg::Loaded { hash, error }, _))) if hash == artifact.hash => {
                if let Some(e) = error {
                    return Err(Error::Usage(e));
                }
                self.bound = Some(Bound {
                    hash: artifact.hash.clone(),
                    tools,
                });
                Ok(())
            }
            Ok(Ok(_)) | Ok(Err(_)) => {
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

    /// [`crate::load_toolkit`] then [`load`](Self::load).
    pub fn load_path(&mut self, path: &Path) -> Result<()> {
        let a = crate::load_toolkit(path, &mut |_| {})?;
        self.load(&a)
    }

    /// Call one export of the bound bundle in a fresh global context.
    /// `args` is a JSON object of named arguments. The network grant is the
    /// tool's `@allowNet`, intersected with `grants.net` when that is not
    /// empty. A call past `timeout` kills the worker.
    pub fn call(
        &mut self,
        export: &str,
        args: &serde_json::Value,
        grants: &Grants,
        timeout: Duration,
    ) -> std::result::Result<CallOutput, CallError> {
        if let Some(e) = self.gone() {
            return Err(CallError {
                error: e,
                stderr: vec![],
                worker_alive: false,
            });
        }
        if timeout.is_zero() {
            return Err(Error::Usage("the timeout must be positive".into()).into());
        }
        let bound = self
            .bound
            .as_ref()
            .ok_or_else(|| Error::Usage("load a bundle before calling it".into()))?;
        let tool = bound
            .tools
            .iter()
            .find(|t| t.export_name == export)
            .ok_or_else(|| crate::no_such_tool(export, &bound.tools))?;
        let call_args = toolkit::map_args(tool, args)?;
        let grants = toolkit::effective_grants(tool, grants);
        let prefixes = grants.canonical_read_prefixes()?;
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
            export: export.to_string(),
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
        let sent = protocol::write_frame(&mut *self.writer.lock().unwrap(), &msg, &[]);
        if let Err(e) = sent {
            let why = self.death_reason(&format!("sending the call failed: {e}"));
            return Err(self.fail_dead(why));
        }
        let mut server = FetchServer::new(self.writer.clone(), grants, client, deadline, max_body);
        let outcome = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.frames.recv_timeout(left) {
                Ok(Ok((
                    WorkerMsg::Fetch {
                        id,
                        method,
                        url,
                        headers,
                    },
                    body,
                ))) => {
                    if !server.fetch(id, method, url, headers, body) {
                        break Err("it reused a live fetch id".to_string());
                    }
                }
                Ok(Ok((WorkerMsg::Abort { id }, _))) => server.abort(id),
                Ok(Ok((
                    WorkerMsg::Result {
                        call: c,
                        status,
                        value_len,
                    },
                    body,
                ))) if c == call && value_len <= body.len() => break Ok((status, value_len, body)),
                Ok(Ok(_)) => break Err("it sent an unexpected frame".to_string()),
                Ok(Err(e)) => break Err(format!("it sent a broken frame: {e}")),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    server.finish();
                    self.kill("a call hit its wall-clock limit".into());
                    return Err(CallError {
                        error: Error::Limit(LimitKind::Timeout),
                        stderr: vec![],
                        worker_alive: false,
                    });
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    server.finish();
                    let why = self.death_reason("it exited during a call");
                    return Err(self.fail_dead(why));
                }
            }
        };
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
        let oom = self.leaf.as_ref().is_some_and(|l| l.stats().oom_kills > 0);
        #[cfg(target_os = "macos")]
        let oom = self.mem_exceeded.load(Ordering::SeqCst);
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
        #[cfg(target_os = "macos")]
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
