//! The parent process of a run.
//!
//! The parent never creates a JavaScriptCore context. It:
//!
//! 1. creates a socketpair and (Linux) a cgroup leaf,
//! 2. forks; the child joins its own process group, moves itself into the
//!    cgroup leaf (Linux) or applies rlimits (macOS), puts the channel on
//!    descriptor 3, and execs the same binary as `--worker` with a cleared
//!    environment and fixed internal settings,
//! 3. sends the script in the first frame, then serves `fetch` frames,
//! 4. waits with the deadline and sends `SIGKILL` to the process group when
//!    it passes, closing the channel so in-flight requests are abandoned.
//!
//! A partial stdout from a killed or failed worker is never a result.

// The subprocess helpers stay in this file so the Linux path is the same
// source. On Android `execute` is a stub, so those helpers are uncalled.
#![cfg_attr(target_os = "android", allow(dead_code))]

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_os = "android"))]
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::permissions::{Grants, Limits};
use crate::prepare::Diagnostic;
use crate::protocol::{
    self, FrameError, Init, MAX_FETCHES_PER_RUN, MAX_IN_FLIGHT, Mode, ParentMsg, WORKER_FD,
    WorkerMsg,
};
use crate::{Error, Result, net};
#[cfg(not(target_os = "android"))]
use crate::{LimitKind, worker};

/// Process groups of the workers this process is supervising right now.
pub(crate) static ACTIVE: Mutex<Vec<libc::pid_t>> = Mutex::new(Vec::new());

/// Kill every worker this process is supervising (`SIGKILL` to each process
/// group). Each `execute` still reaps its worker and removes its cgroup
/// leaf. The CLI calls this from its signal thread on SIGTERM / SIGINT.
/// Returns how many workers were running.
pub fn kill_active_workers() -> usize {
    let active = ACTIVE.lock().unwrap();
    for pid in active.iter() {
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    active.len()
}

/// Error codes from the pre-exec hook carry their step in the thousands.
const STEP: i32 = 10_000;

/// What the worker evaluates.
#[derive(Debug, Clone)]
pub struct Script {
    pub mode: Mode,
    pub code: String,
    pub source_url: String,
    pub source_map: Option<String>,
    /// A toolkit call: the named export instead of the default export.
    pub export: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StderrMode {
    /// Forward the worker's stderr to this process's stderr as it arrives.
    /// The CLI uses this. Past `max_stderr_bytes` the middle is dropped:
    /// the first half is forwarded live, the last half and a truncation
    /// marker are written when the worker exits.
    #[default]
    Inherit,
    /// Collect it into [`RunOutput::stderr`] (and into the error message),
    /// truncated the same way.
    Capture,
}

/// The default cap on a tool's JSON result (stdout): 1 MiB.
pub const DEFAULT_MAX_STDOUT: usize = 1024 * 1024;
/// The default cap on what is kept of a tool's stderr: 1 MiB.
pub const DEFAULT_MAX_STDERR: usize = 1024 * 1024;

pub type DiagnosticSink = Arc<dyn Fn(&Diagnostic) + Send + Sync>;

#[derive(Clone)]
pub struct RunConfig {
    /// The sugarbun binary to exec as the worker. Defaults to
    /// `SUGARBUN_CLI`, then the current executable.
    pub worker_exe: Option<PathBuf>,
    pub stderr: StderrMode,
    /// Receives warnings (and errors) from the Node built-in checks.
    pub on_diagnostic: DiagnosticSink,
    /// A result over this many bytes is a limit failure (exit 4). The worker
    /// is killed as soon as it passes the cap.
    pub max_stdout_bytes: usize,
    /// At most this many bytes of the worker's stderr are kept (captured or
    /// forwarded); the middle of anything longer is replaced by a marker.
    pub max_stderr_bytes: usize,
}

impl Default for RunConfig {
    fn default() -> Self {
        RunConfig {
            worker_exe: None,
            stderr: StderrMode::Inherit,
            on_diagnostic: Arc::new(|d| eprintln!("{d}")),
            max_stdout_bytes: DEFAULT_MAX_STDOUT,
            max_stderr_bytes: DEFAULT_MAX_STDERR,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunStats {
    /// Fork to reap.
    pub wall: Duration,
    /// Peak resident set of the worker process, from `wait4`.
    pub worker_max_rss_bytes: u64,
    /// `memory.peak` of the worker's cgroup leaf (Linux).
    pub cgroup_memory_peak_bytes: Option<u64>,
    /// Which memory cap applied to the worker.
    pub memory_limit: MemoryLimit,
}

/// How a worker's memory is capped on this host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MemoryLimit {
    /// Linux with a delegated cgroup v2 tree (`SUGARBUN_CGROUP`): the
    /// worker's leaf has `memory.max`, `memory.swap.max = 0`, and `cpu.max`.
    #[default]
    Cgroup,
    /// No cgroup (macOS, or Linux without `SUGARBUN_CGROUP`, such as ECS
    /// Fargate): the parent polls the worker's memory every 5 ms (macOS:
    /// physical footprint; Linux: anonymous resident memory) and kills it
    /// past the cap. A fast allocation can overshoot between polls. CPU time
    /// is `RLIMIT_CPU` on one-shot runs; there is no CPU share limit.
    /// JavaScriptCore has no heap cap of its own, and `RLIMIT_AS` does not
    /// work as one: the engine reserves tens of GiB of address space up
    /// front and allocates typed arrays inside that reservation.
    Watchdog,
    /// Android. There is no cgroup v2 to delegate, and a parent-side
    /// watchdog would kill the embedding process. The cap is JavaScriptCore's
    /// `gcMaxHeapSize`, applied through the `JSC_gcMaxHeapSize` environment
    /// variable before the first context. Android `libjsc.so` does not export
    /// the C++ option symbols; `sugarbun_jsc_heap_symbols` reports that.
    JscHeap,
}

impl MemoryLimit {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryLimit::Cgroup => "cgroup",
            MemoryLimit::Watchdog => "watchdog",
            MemoryLimit::JscHeap => "jsc-heap",
        }
    }
}

/// The environment variable naming the delegated cgroup v2 directory.
pub const CGROUP_ENV: &str = "SUGARBUN_CGROUP";

/// The memory cap workers get here: a cgroup when `SUGARBUN_CGROUP` is set
/// (Linux), else the fallback for the platform. A set but unusable
/// `SUGARBUN_CGROUP` still fails the run: that is a misconfiguration.
pub fn memory_limit() -> MemoryLimit {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os(CGROUP_ENV).is_some() {
            MemoryLimit::Cgroup
        } else {
            MemoryLimit::Watchdog
        }
    }
    #[cfg(target_os = "android")]
    {
        MemoryLimit::JscHeap
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        MemoryLimit::Watchdog
    }
}

#[derive(Debug, Clone)]
pub struct RunOutput {
    /// `JSON.stringify` of the return value, exactly what goes on stdout.
    pub value_json: String,
    /// The worker's stderr when [`StderrMode::Capture`] was used.
    pub stderr: Vec<u8>,
    pub stats: RunStats,
}

fn worker_exe(config: &RunConfig) -> Result<PathBuf> {
    if let Some(p) = &config.worker_exe {
        return Ok(p.clone());
    }
    if let Some(p) = std::env::var_os("SUGARBUN_CLI") {
        return Ok(PathBuf::from(p));
    }
    std::env::current_exe()
        .map_err(|e| Error::Sandbox(format!("locating the sugarbun binary: {e}")))
}

/// Writes that never raise `SIGPIPE`: a killed worker must not take the
/// parent with it.
pub(crate) struct Channel(pub(crate) UnixStream);

impl Write for Channel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(target_os = "linux")]
        let flags = libc::MSG_NOSIGNAL;
        #[cfg(not(target_os = "linux"))]
        let flags = 0;
        let n = unsafe { libc::send(self.0.as_raw_fd(), buf.as_ptr().cast(), buf.len(), flags) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn channel_pair() -> Result<(UnixStream, UnixStream)> {
    let (a, b) = UnixStream::pair().map_err(|e| Error::Sandbox(format!("socketpair: {e}")))?;
    #[cfg(target_os = "macos")]
    for s in [&a, &b] {
        let one: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&one as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    Ok((a, b))
}

/// The worker's command: `--worker`, an empty environment, null stdin,
/// piped stdout and stderr, its own process group, the channel on
/// [`WORKER_FD`], no core dumps, and (Linux) the cgroup leaf and
/// `PR_SET_PDEATHSIG`, or (macOS) `RLIMIT_CPU` when `cpu_secs` is set.
///
/// `PR_SET_PDEATHSIG` fires when the thread that forks exits, so the thread
/// that spawns this command must outlive the worker.
pub(crate) fn worker_command(
    exe: &std::path::Path,
    child_fd: i32,
    #[cfg(target_os = "linux")] procs: Option<std::ffi::CString>,
    cpu_secs: Option<u64>,
) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg("--worker")
        .env_clear()
        // GLib otherwise consults /etc/passwd to discover a home directory.
        // This fixed nonexistent home grants no filesystem access.
        .env("HOME", "/nonexistent")
        .env(
            crate::confinement::ENV,
            std::env::var(crate::confinement::ENV).unwrap_or_else(|_| "strict".into()),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    #[cfg(target_os = "linux")]
    let parent_pid = unsafe { libc::getpid() };

    // SAFETY: only async-signal-safe calls between fork and exec. A failing
    // step reports `step * STEP + errno` so the parent can say which one.
    unsafe {
        cmd.pre_exec(move || {
            let fail = |step: i32| {
                io::Error::from_raw_os_error(
                    step * STEP + io::Error::last_os_error().raw_os_error().unwrap_or(0),
                )
            };
            if child_fd == WORKER_FD {
                if libc::fcntl(child_fd, libc::F_SETFD, 0) < 0 {
                    return Err(fail(1));
                }
            } else if libc::dup2(child_fd, WORKER_FD) < 0 {
                return Err(fail(1));
            }
            let zero = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            libc::setrlimit(libc::RLIMIT_CORE, &zero);
            #[cfg(target_os = "linux")]
            {
                // A supervisor that is killed (a cancelled Python run, say)
                // takes the worker with it.
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::getppid() != parent_pid
                {
                    return Err(fail(2));
                }
                if let Some(procs) = &procs {
                    let fd = libc::open(procs.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
                    if fd < 0 {
                        return Err(fail(3));
                    }
                    let n = libc::write(fd, b"0\n".as_ptr().cast(), 2);
                    let err = fail(3);
                    libc::close(fd);
                    if n != 2 {
                        return Err(err);
                    }
                }
            }
            // Without a cgroup, CPU time is an rlimit and memory is watched
            // from the parent (see `watch_memory`).
            if let Some(cpu_secs) = cpu_secs {
                let cpu = libc::rlimit {
                    rlim_cur: cpu_secs,
                    rlim_max: cpu_secs + 1,
                };
                if libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0 {
                    return Err(fail(4));
                }
            }
            Ok(())
        });
    }
    cmd
}

/// What a failed `spawn` of [`worker_command`] means.
pub(crate) fn spawn_error(
    e: io::Error,
    #[cfg(target_os = "linux")] leaf_path: Option<&std::path::Path>,
    exe: &std::path::Path,
) -> Error {
    let e = match e.raw_os_error() {
        Some(code) if code >= STEP => {
            let step = match code / STEP {
                1 => "putting the channel on fd 3",
                2 => "PR_SET_PDEATHSIG",
                3 => "joining the cgroup leaf",
                4 => "setrlimit(RLIMIT_CPU)",
                _ => "worker setup",
            };
            let inner = io::Error::from_raw_os_error(code % STEP);
            io::Error::new(inner.kind(), format!("{step}: {inner}"))
        }
        _ => e,
    };
    #[cfg(target_os = "linux")]
    if let Some(leaf_path) = leaf_path
        && e.kind() == io::ErrorKind::PermissionDenied
    {
        return Error::Sandbox(format!(
            "the worker could not join {}: {e}. The supervisor has to run inside the delegated \
             cgroup tree, in a sibling of the worker leaves (see scripts/setup-cgroup.sh)",
            leaf_path.display()
        ));
    }
    Error::Sandbox(format!("starting the worker ({}): {e}", exe.display()))
}

#[cfg(target_os = "android")]
pub fn execute(
    script: Script,
    grants: &Grants,
    limits: &Limits,
    args_json: Option<&str>,
    config: &RunConfig,
) -> Result<RunOutput> {
    let _ = (script, grants, limits, args_json, config);
    Err(Error::Sandbox(
        "Android has no worker subprocess; sugarbun_eval and sugarbun_run_export run in-process \
(see docs/android.md)"
            .into(),
    ))
}

#[cfg(not(target_os = "android"))]
pub fn execute(
    script: Script,
    grants: &Grants,
    limits: &Limits,
    args_json: Option<&str>,
    config: &RunConfig,
) -> Result<RunOutput> {
    if let Some(a) = args_json {
        serde_json::from_str::<serde::de::IgnoredAny>(a)
            .map_err(|e| Error::Usage(format!("--args is not valid JSON: {e}")))?;
    }
    if limits.memory_mb == 0 || limits.cpus == 0 || limits.timeout.is_zero() {
        return Err(Error::Usage("limits must be positive".into()));
    }
    limits.check_mib_caps()?;
    let max_body = limits.max_body_bytes();
    let prefixes = grants.canonical_read_prefixes()?;
    let write_scope = Arc::new(crate::fs_write::WriteScope {
        grants: grants.canonical_write_grants()?,
        read_prefixes: prefixes.clone(),
        max_file_bytes: max_body,
        budget: crate::fs_write::WriteBudget::new(limits.max_write_bytes()),
    });
    let env = grants
        .env_names
        .iter()
        .map(|n| (n.clone(), std::env::var(n).ok()))
        .collect();
    let init = Init {
        mode: script.mode,
        code: script.code,
        source_url: script.source_url,
        source_map: script.source_map,
        args: args_json.map(str::to_string),
        export: script.export,
        env,
        read_prefixes: prefixes
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect(),
        max_body,
        stateful: false,
    };
    let client = net::Client::new(grants).map_err(Error::Usage)?;
    let exe = worker_exe(config)?;

    let (parent_sock, child_sock) = channel_pair()?;

    let mode = memory_limit();
    #[cfg(target_os = "linux")]
    let leaf = match mode {
        MemoryLimit::Cgroup => Some(crate::cgroup::Leaf::create(limits)?),
        _ => None,
    };

    let child_fd = child_sock.as_raw_fd();
    let mem_bytes = limits.memory_mb.saturating_mul(1024 * 1024);
    let mut cmd = worker_command(
        &exe,
        child_fd,
        #[cfg(target_os = "linux")]
        leaf.as_ref().map(|l| l.procs.clone()),
        (mode != MemoryLimit::Cgroup).then(|| limits.timeout.as_secs().max(1) + 1),
    );

    let started = Instant::now();
    let deadline = started + limits.timeout;
    let mut child = cmd.spawn().map_err(|e| {
        spawn_error(
            e,
            #[cfg(target_os = "linux")]
            leaf.as_ref().map(|l| l.path()),
            &exe,
        )
    })?;
    drop(child_sock);
    let pid = child.id() as libc::pid_t;
    ACTIVE.lock().unwrap().push(pid);

    // Both pipes are read until EOF whatever happens, so the worker never
    // blocks on a full pipe, and neither is buffered past its cap.
    let stdout = child.stdout.take().expect("stdout is piped");
    let max_stdout = config.max_stdout_bytes;
    let stdout_thread = thread::spawn(move || read_stdout(stdout, max_stdout, pid));
    let stderr = child.stderr.take().expect("stderr is piped");
    let (max_stderr, forward) = (
        config.max_stderr_bytes,
        config.stderr == StderrMode::Inherit,
    );
    let stderr_thread = thread::spawn(move || read_stderr(stderr, max_stderr, forward));

    let proxy_sock = parent_sock
        .try_clone()
        .map_err(|e| Error::Sandbox(e.to_string()))?;
    let proxy_grants = grants.clone();
    let proxy_thread = thread::spawn(move || {
        serve(
            proxy_sock,
            init,
            proxy_grants,
            write_scope,
            client,
            deadline,
            max_body,
        )
    });

    let (mem_exceeded, watch_done) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let watchdog = (mode != MemoryLimit::Cgroup).then(|| {
        let (exceeded, done) = (mem_exceeded.clone(), watch_done.clone());
        thread::spawn(move || watch_memory(pid, mem_bytes, &exceeded, &done))
    });

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        loop {
            // Wait without reaping, so the pid (and its process group) stay
            // ours until the main thread has sent any kill.
            let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
            let r = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if r == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
        let _ = tx.send(());
    });

    let timed_out = matches!(
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    // Kill the whole group. On a normal exit this only sweeps up stragglers.
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    watch_done.store(true, Ordering::SeqCst);
    if let Some(w) = watchdog {
        let _ = w.join();
    }

    let mut status: libc::c_int = 0;
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    loop {
        let r = unsafe { libc::wait4(pid, &mut status, 0, &mut usage) };
        if r == pid || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break;
        }
    }
    let wall = started.elapsed();
    ACTIVE.lock().unwrap().retain(|p| *p != pid);
    let _ = parent_sock.shutdown(std::net::Shutdown::Both);
    // `child` is reaped already; dropping it does not wait again.
    std::mem::forget(child);

    let (out, stdout_over) = stdout_thread.join().unwrap_or_default();
    let err_bytes = stderr_thread.join().unwrap_or_default();
    let startup_error = proxy_thread.join().ok().flatten();

    #[cfg(target_os = "linux")]
    let leaf_stats = leaf.as_ref().map(|l| l.stats()).unwrap_or_default();
    #[cfg(target_os = "linux")]
    drop(leaf);

    #[cfg(target_os = "linux")]
    let rss_unit = 1024u64;
    #[cfg(not(target_os = "linux"))]
    let rss_unit = 1u64;
    let stats = RunStats {
        wall,
        worker_max_rss_bytes: (usage.ru_maxrss.max(0) as u64) * rss_unit,
        #[cfg(target_os = "linux")]
        cgroup_memory_peak_bytes: leaf_stats.memory_peak,
        #[cfg(not(target_os = "linux"))]
        cgroup_memory_peak_bytes: None,
        memory_limit: mode,
    };

    if timed_out {
        return Err(Error::Limit(LimitKind::Timeout));
    }
    #[cfg(target_os = "linux")]
    if leaf_stats.oom_kills > 0 {
        return Err(Error::Limit(LimitKind::Memory));
    }
    if mem_exceeded.load(Ordering::SeqCst) {
        return Err(Error::Limit(LimitKind::Memory));
    }
    if stdout_over {
        return Err(Error::Limit(LimitKind::Output {
            limit: config.max_stdout_bytes,
        }));
    }
    if let Some(message) = startup_error {
        return Err(Error::Sandbox(message));
    }
    let captured = || String::from_utf8_lossy(&err_bytes).trim().to_string();
    if libc::WIFSIGNALED(status) {
        let sig = libc::WTERMSIG(status);
        if sig == libc::SIGXCPU {
            return Err(Error::Limit(LimitKind::Cpu));
        }
        return Err(Error::Guest(format!("the worker died from signal {sig}")));
    }
    match libc::WEXITSTATUS(status) {
        worker::EXIT_OK => {
            if serde_json::from_slice::<serde::de::IgnoredAny>(&out).is_err() {
                return Err(Error::Sandbox(
                    "the worker exited 0 without a complete JSON value".into(),
                ));
            }
            let value_json = String::from_utf8(out)
                .map_err(|_| Error::Sandbox("worker output is not UTF-8".into()))?;
            Ok(RunOutput {
                value_json,
                stderr: err_bytes,
                stats,
            })
        }
        worker::EXIT_GUEST => Err(Error::Guest(match config.stderr {
            StderrMode::Capture => captured(),
            StderrMode::Inherit => "the tool failed".into(),
        })),
        worker::EXIT_INTERNAL => Err(Error::Sandbox(match config.stderr {
            StderrMode::Capture => captured(),
            StderrMode::Inherit => "the worker hit an internal error".into(),
        })),
        code => Err(Error::Sandbox(format!(
            "the worker exited with status {code}"
        ))),
    }
}

const CHUNK: usize = 64 * 1024;

/// Read the worker's stdout to EOF, keeping at most `cap` bytes. Past the
/// cap the result is already a failure, so the worker's process group is
/// killed (the pid is not reaped until this thread's pipe hits EOF and the
/// main thread's `wait4`), and the rest is drained and dropped.
fn read_stdout(mut r: impl Read, cap: usize, pid: libc::pid_t) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut over = false;
    let mut buf = vec![0u8; CHUNK];
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if !over && kept.len() + n <= cap {
                    kept.extend_from_slice(&buf[..n]);
                } else if !over {
                    over = true;
                    kept = Vec::new();
                    unsafe { libc::kill(-pid, libc::SIGKILL) };
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (kept, over)
}

/// The first and last halves of a stream, with a count of what was dropped
/// between them.
pub struct HeadTail {
    half: usize,
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    dropped: u64,
}

impl HeadTail {
    pub fn new(cap: usize) -> Self {
        HeadTail {
            half: cap / 2,
            head: Vec::new(),
            tail: std::collections::VecDeque::new(),
            dropped: 0,
        }
    }

    /// Bytes that belong to the head (to forward live), and keep the rest.
    pub fn push<'a>(&mut self, mut data: &'a [u8]) -> &'a [u8] {
        let room = self.half - self.head.len();
        let to_head = room.min(data.len());
        let (head, rest) = data.split_at(to_head);
        self.head.extend_from_slice(head);
        data = rest;
        for &b in data {
            if self.tail.len() == self.half {
                self.tail.pop_front();
                self.dropped += 1;
            }
            self.tail.push_back(b);
        }
        head
    }

    /// Everything after the head: the marker (if anything was dropped) and
    /// the tail.
    pub fn rest(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if self.dropped > 0 {
            out.extend_from_slice(
                format!("\n[sugarbun: {} bytes of stderr truncated]\n", self.dropped).as_bytes(),
            );
        }
        out.extend(self.tail.iter().copied());
        out
    }

    pub fn finish(self) -> Vec<u8> {
        let rest = self.rest();
        let mut out = self.head;
        out.extend_from_slice(&rest);
        out
    }
}

/// Read the worker's stderr to EOF, keeping the first and last halves of
/// `cap`. When `forward` is set the head goes to this process's stderr as it
/// arrives and the rest is written at EOF; nothing is returned then.
fn read_stderr(mut r: impl Read, cap: usize, forward: bool) -> Vec<u8> {
    let mut ht = HeadTail::new(cap.max(2));
    let mut buf = vec![0u8; CHUNK];
    let mut err = std::io::stderr();
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let head = ht.push(&buf[..n]);
                if forward && !head.is_empty() {
                    let _ = err.write_all(head);
                    let _ = err.flush();
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if forward {
        let _ = err.write_all(&ht.rest());
        let _ = err.flush();
        Vec::new()
    } else {
        ht.finish()
    }
}

/// The parent-side memory cap without a cgroup: poll the worker's
/// resident memory (macOS: physical footprint; Linux: anonymous resident
/// memory) and kill
/// its process group when it passes the cap. Coarser than a cgroup: a fast
/// allocation can overshoot between polls.
pub(crate) fn watch_memory(pid: libc::pid_t, cap: u64, exceeded: &AtomicBool, done: &AtomicBool) {
    while !done.load(Ordering::SeqCst) {
        let Some(used) = resident_bytes(pid) else {
            return;
        };
        if used > cap {
            exceeded.store(true, Ordering::SeqCst);
            unsafe { libc::kill(-pid, libc::SIGKILL) };
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn resident_bytes(pid: libc::pid_t) -> Option<u64> {
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::proc_pid_rusage(
            pid,
            libc::RUSAGE_INFO_V2,
            (&mut info as *mut libc::rusage_info_v2).cast(),
        )
    };
    (r == 0).then_some(info.ri_phys_footprint)
}

/// Resident memory that is not file-backed (resident minus shared pages in
/// `statm`): the JavaScriptCore and ICU libraries the worker maps count
/// once in a cgroup, and not at all here.
/// Android does not poll a worker. The memory cap is the JavaScriptCore
/// heap limit, applied in-process. This stub exists so the watchdog
/// function still type-checks if a caller reaches it.
#[cfg(target_os = "android")]
pub(crate) fn resident_bytes(_pid: libc::pid_t) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
pub(crate) fn resident_bytes(pid: libc::pid_t) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let mut fields = statm.split_whitespace().skip(1);
    let resident: u64 = fields.next()?.parse().ok()?;
    let shared: u64 = fields.next()?.parse().ok()?;
    let pages = resident.saturating_sub(shared);
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
    Some(pages * page)
}

/// The parent's fetch threads for one run.
///
/// A slot is taken when a request's thread starts and given back only when
/// that thread has exited. System DNS has a separate process-wide bound. Aborting a request shuts its connection down
/// but does not free the slot, so fetch-and-abort churn cannot grow the
/// parent's threads past [`MAX_IN_FLIGHT`].
#[derive(Default)]
struct InFlight {
    slots: HashMap<u32, Slot>,
    started: usize,
}

struct Slot {
    agent: ureq::Agent,
    dns_cancelled: Arc<AtomicBool>,
    aborted: bool,
}

/// What the parent does with a `Fetch` frame.
enum Admit {
    Start(ureq::Agent),
    Refuse(String),
    /// A worker reusing a live id is broken or hostile.
    Hostile,
}

impl InFlight {
    fn admit(&mut self, id: u32, client: &net::Client) -> Admit {
        if self.slots.contains_key(&id) {
            return Admit::Hostile;
        }
        if self.slots.len() >= MAX_IN_FLIGHT {
            return Admit::Refuse(format!(
                "at most {MAX_IN_FLIGHT} fetch calls may be in flight"
            ));
        }
        if self.started >= MAX_FETCHES_PER_RUN {
            return Admit::Refuse(format!("at most {MAX_FETCHES_PER_RUN} fetch calls per run"));
        }
        let (agent, dns_cancelled) = client.agent();
        self.started += 1;
        self.slots.insert(
            id,
            Slot {
                agent: agent.clone(),
                dns_cancelled,
                aborted: false,
            },
        );
        Admit::Start(agent)
    }

    fn abort(&mut self, id: u32) {
        if let Some(slot) = self.slots.get_mut(&id) {
            slot.aborted = true;
            slot.dns_cancelled.store(true, Ordering::SeqCst);
            slot.agent.clone().shutdown();
        }
    }

    fn abort_all(&mut self) {
        for slot in self.slots.values_mut() {
            slot.aborted = true;
            slot.dns_cancelled.store(true, Ordering::SeqCst);
            slot.agent.clone().shutdown();
        }
    }
}

/// Send the script, then answer `fetch` frames until the worker goes away.
/// Every request thread has exited by the time this returns.
fn serve(
    sock: UnixStream,
    init: Init,
    grants: Grants,
    write_scope: Arc<crate::fs_write::WriteScope>,
    client: net::Client,
    deadline: Instant,
    max_body: usize,
) -> Option<String> {
    let Ok(write_half) = sock.try_clone() else {
        return None;
    };
    let writer = Arc::new(Mutex::new(Channel(write_half)));
    if protocol::write_frame(&mut *writer.lock().unwrap(), &init, &[]).is_err() {
        return None;
    }
    let read_prefixes = init
        .read_prefixes
        .iter()
        .map(PathBuf::from)
        .collect::<Vec<_>>();
    drop(init);
    let mut reader = sock;
    let mut server = FetchServer::new(writer, grants, client, deadline, max_body);
    let mut startup_error = None;
    loop {
        let frame: std::result::Result<Option<(WorkerMsg, Vec<u8>)>, FrameError> =
            protocol::read_frame(&mut reader, protocol::max_worker_frame(max_body));
        match frame {
            Ok(Some((WorkerMsg::StartupFailed { message }, _))) => {
                startup_error = Some(message);
                break;
            }
            Ok(Some((WorkerMsg::Read { id, path }, _))) => {
                if !serve_read(
                    server.writer.clone(),
                    id,
                    path,
                    read_prefixes.clone(),
                    max_body,
                    deadline,
                ) {
                    let _ = reader.shutdown(std::net::Shutdown::Both);
                    break;
                }
            }
            Ok(Some((WorkerMsg::Write { id, path, op }, body))) => {
                if !serve_write(
                    server.writer.clone(),
                    id,
                    op,
                    path,
                    body,
                    write_scope.clone(),
                    deadline,
                ) {
                    let _ = reader.shutdown(std::net::Shutdown::Both);
                    break;
                }
            }
            Ok(Some((WorkerMsg::Abort { id }, _))) => server.abort(id),
            Ok(Some((
                WorkerMsg::Fetch {
                    id,
                    method,
                    url,
                    headers,
                },
                body,
            ))) => {
                if !server.fetch(id, method, url, headers, body) {
                    let _ = reader.shutdown(std::net::Shutdown::Both);
                    break;
                }
            }
            Ok(Some((WorkerMsg::HostCall { id, .. } | WorkerMsg::StreamOpen { id, .. }, _))) => {
                let msg = ParentMsg::HostResult {
                    id,
                    ok: false,
                    bin: 0,
                };
                let text = "host calls are only answered on a warm worker with a host handler";
                let _ = protocol::write_frame(
                    &mut *server.writer.lock().unwrap(),
                    &msg,
                    text.as_bytes(),
                );
            }
            // Chunks of a stream that was refused above.
            Ok(Some((
                WorkerMsg::StreamChunk { .. }
                | WorkerMsg::StreamEnd { .. }
                | WorkerMsg::StreamAbort { .. }
                | WorkerMsg::StreamCredit { .. },
                _,
            ))) => {}
            Ok(None) | Err(FrameError::Io(_)) => break,
            // Hostile or broken input (a warm-worker frame here is too).
            // Stop serving this worker.
            Ok(Some(_)) | Err(FrameError::TooLarge(_) | FrameError::Malformed(_)) => {
                let _ = reader.shutdown(std::net::Shutdown::Both);
                break;
            }
        }
    }
    server.finish();
    startup_error
}

/// The parent side of `fetch` for one run or one warm call: admits each
/// request, performs it on its own thread under `grants`, and writes the
/// answer on the channel.
pub(crate) struct FetchServer {
    pub(crate) writer: Arc<Mutex<Channel>>,
    inflight: Arc<Mutex<InFlight>>,
    threads: Vec<thread::JoinHandle<()>>,
    grants: Arc<Grants>,
    client: net::Client,
    deadline: Instant,
    max_body: usize,
}

impl FetchServer {
    pub(crate) fn new(
        writer: Arc<Mutex<Channel>>,
        grants: Grants,
        client: net::Client,
        deadline: Instant,
        max_body: usize,
    ) -> Self {
        FetchServer {
            writer,
            inflight: Arc::new(Mutex::new(InFlight::default())),
            threads: Vec::new(),
            grants: Arc::new(grants),
            client,
            deadline,
            max_body,
        }
    }

    pub(crate) fn abort(&mut self, id: u32) {
        self.inflight.lock().unwrap().abort(id);
    }

    /// Start one request. False when the worker reused a live id, which a
    /// well-behaved worker never does: the caller stops serving it.
    pub(crate) fn fetch(
        &mut self,
        id: u32,
        method: String,
        url: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> bool {
        let admitted = self.inflight.lock().unwrap().admit(id, &self.client);
        let agent = match admitted {
            Admit::Start(a) => a,
            Admit::Refuse(message) => {
                let msg = ParentMsg::Error { id, message };
                let _ = protocol::write_frame(&mut *self.writer.lock().unwrap(), &msg, &[]);
                return true;
            }
            Admit::Hostile => return false,
        };
        let (out, slots, grants) = (
            self.writer.clone(),
            self.inflight.clone(),
            self.grants.clone(),
        );
        let (deadline, max_body) = (self.deadline, self.max_body);
        let spawned = thread::Builder::new()
            .name("sugarbun-fetch".into())
            .spawn(move || {
                let res = net::perform(
                    &agent, &grants, &method, &url, &headers, body, deadline, max_body,
                );
                let aborted = slots
                    .lock()
                    .unwrap()
                    .slots
                    .get(&id)
                    .is_none_or(|s| s.aborted);
                // Past the deadline the worker is about to be killed. An
                // answer now would only let it finish a run that is over.
                if Instant::now() < deadline {
                    let mut w = out.lock().unwrap();
                    let _ = match (aborted, res) {
                        (true, _) => {
                            protocol::write_frame(&mut *w, &ParentMsg::Aborted { id }, &[])
                        }
                        (false, Ok(r)) => protocol::write_frame(
                            &mut *w,
                            &ParentMsg::Response {
                                id,
                                status: r.status,
                                status_text: r.status_text,
                                url: r.url,
                                redirected: r.redirected,
                                headers: r.headers,
                            },
                            &r.body,
                        ),
                        (false, Err(message)) => {
                            protocol::write_frame(&mut *w, &ParentMsg::Error { id, message }, &[])
                        }
                    };
                }
                slots.lock().unwrap().slots.remove(&id);
            });
        match spawned {
            Ok(t) => self.threads.push(t),
            Err(e) => {
                self.inflight.lock().unwrap().slots.remove(&id);
                let message = format!("could not start the request: {e}");
                let msg = ParentMsg::Error { id, message };
                let _ = protocol::write_frame(&mut *self.writer.lock().unwrap(), &msg, &[]);
            }
        }
        // Reap finished threads so the list stays short on long runs.
        self.threads.retain(|t| !t.is_finished());
        true
    }

    /// Stop every request, then wait for the threads. Shutdown interrupts a
    /// connected socket at once; a connect or DNS lookup in progress ends
    /// within CONNECT_TIMEOUT.
    pub(crate) fn finish(self) {
        self.inflight.lock().unwrap().abort_all();
        for t in self.threads {
            let _ = t.join();
        }
    }
}

/// Process-wide count of admitted file reads and writes.
static FS_TASKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// One admitted file task. At most eight exist at once, with no queue.
struct FsSlot;

impl FsSlot {
    fn admit() -> Option<FsSlot> {
        FS_TASKS
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < 8).then_some(n + 1)
            })
            .ok()
            .map(|_| FsSlot)
    }
}

impl Drop for FsSlot {
    fn drop(&mut self) {
        FS_TASKS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Perform one guest write on its own thread, sharing the file-task admission
/// bound with reads. A write whose admission or start comes after the
/// deadline is not performed; one already started can finish after it (the
/// reply is then dropped). Returns false when admission fails.
pub(crate) fn serve_write(
    writer: Arc<Mutex<Channel>>,
    id: u32,
    op: crate::fs_write::WriteOp,
    path: String,
    data: Vec<u8>,
    scope: Arc<crate::fs_write::WriteScope>,
    deadline: Instant,
) -> bool {
    let Some(slot) = FsSlot::admit() else {
        return false;
    };
    thread::Builder::new()
        .name("sugarbun-write".into())
        .spawn(move || {
            let _slot = slot;
            if Instant::now() >= deadline {
                return;
            }
            let (error, lines) = match crate::fs_write::perform(&op, &path, &data, &scope) {
                Ok(lines) => (None, lines),
                Err(e) => (
                    Some((crate::fs_write::error_name(&e).to_string(), e.to_string())),
                    None,
                ),
            };
            if Instant::now() >= deadline {
                return;
            }
            let _ = protocol::write_frame(
                &mut *writer.lock().unwrap(),
                &ParentMsg::WriteResult { id, error, lines },
                &[],
            );
        })
        .is_ok()
}

/// File I/O cannot be cancelled portably (a network filesystem may stall).
/// Bound admission process-wide with no queue, keeping this work off deadline
/// loops. At most eight tasks/byte budgets can survive a cancelled caller.
/// Authorization uses the admission-time prefix snapshot. Warm grant changes
/// govern subsequent admissions; they do not revoke already admitted reads or
/// bytes already delivered. A native-compromised worker can forge an early
/// Result and receive an earlier read's reply during a later call, up to the
/// old deadline (a write already waiting for the channel lock can finish later).
/// Timeout/error teardown closes the socket; call success does not drain reads.
pub(crate) fn serve_read(
    writer: Arc<Mutex<Channel>>,
    id: u32,
    path: String,
    prefixes: Vec<PathBuf>,
    max_bytes: usize,
    deadline: Instant,
) -> bool {
    let answer = move |result: io::Result<Vec<u8>>| {
        if Instant::now() >= deadline {
            return;
        }
        let (error, body) = match result {
            Ok(body) => (None, body),
            Err(e) => {
                let name = match e.kind() {
                    io::ErrorKind::PermissionDenied => "PermissionDenied",
                    io::ErrorKind::NotFound => "NotFound",
                    io::ErrorKind::InvalidInput => "TypeError",
                    _ => "Error",
                };
                (Some((name.to_string(), e.to_string())), Vec::new())
            }
        };
        let _ = protocol::write_frame(
            &mut *writer.lock().unwrap(),
            &ParentMsg::ReadResult { id, error },
            &body,
        );
    };
    let Some(slot) = FsSlot::admit() else {
        return false;
    };
    // If spawning fails, dropping the closure also releases its admission slot.
    thread::Builder::new()
        .name("sugarbun-read".into())
        .spawn(move || {
            let _slot = slot;
            let result = crate::permissions::check_read(&path, &prefixes)
                .map_err(|error| match error {
                    crate::permissions::ReadDenied::Denied(_) => io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "read path is outside granted prefixes",
                    ),
                    crate::permissions::ReadDenied::NotFound(_) => {
                        io::Error::new(io::ErrorKind::NotFound, "no such file")
                    }
                })
                .and_then(|canonical| {
                    crate::permissions::read_bounded(&canonical, &prefixes, max_bytes)
                });
            answer(result);
        })
        .is_ok()
}
