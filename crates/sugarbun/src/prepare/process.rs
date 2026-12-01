//! Re-exec preparation so parser aborts, CPU and memory stay out of embedders.
use super::{Diagnostic, PrepareOptions, budget};
use crate::{BundleArtifact, Error, Result};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const MEMORY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_WIRE_BYTES: usize = 65 * 1024 * 1024;
static IN_HELPER: AtomicBool = AtomicBool::new(false);
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn isolated() -> bool {
    !cfg!(test) && !cfg!(target_os = "android") && !IN_HELPER.load(Ordering::Relaxed)
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Bundle {
        path: PathBuf,
        options: PrepareOptions,
    },
    Source {
        source: String,
        name: String,
        options: PrepareOptions,
    },
    Check {
        code: String,
        map: Option<String>,
    },
    Inspect {
        source: String,
        name: String,
        modules: Vec<String>,
    },
    InspectPath {
        path: PathBuf,
        modules: Vec<String>,
    },
    Artifact {
        bytes: String,
        name: String,
    },
    ArtifactPath {
        path: PathBuf,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Output {
    Bundle(BundleArtifact),
    Inspection(crate::toolkit::Inspection),
    Checked,
}

#[derive(Serialize, Deserialize)]
struct Response {
    result: std::result::Result<Output, Failure>,
    diagnostics: Vec<Diagnostic>,
}
#[derive(Serialize, Deserialize)]
enum Failure {
    Usage(String),
    Prepare(Vec<Diagnostic>),
    Other(String),
}
impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        match e {
            Error::Usage(s) => Self::Usage(s),
            Error::Prepare(d) => Self::Prepare(d),
            other => Self::Other(other.to_string()),
        }
    }
}
impl From<Failure> for Error {
    fn from(e: Failure) -> Self {
        match e {
            Failure::Usage(s) => Self::Usage(s),
            Failure::Prepare(d) => Self::Prepare(d),
            Failure::Other(s) => Self::Sandbox(format!("preparation: {s}")),
        }
    }
}
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

thread_local! { static EXECUTABLE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) }; }
/// Select the preparation executable for this thread's synchronous operation.
/// The previous selection is restored even if the operation unwinds.
pub fn with_executable<T>(exe: Option<&std::path::Path>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            EXECUTABLE.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = EXECUTABLE.with(|slot| match exe {
        Some(exe) => slot.replace(Some(exe.to_owned())),
        None => slot.borrow().clone(),
    });
    let _restore = Restore(previous);
    f()
}
struct SourceDirectory(PathBuf);
impl Drop for SourceDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct ActiveHelper(libc::pid_t);
impl Drop for ActiveHelper {
    fn drop(&mut self) {
        crate::supervisor::ACTIVE
            .lock()
            .unwrap()
            .retain(|p| *p != self.0);
    }
}

pub(crate) fn request(
    request: impl FnOnce() -> Result<Request>,
    report: &mut dyn FnMut(&Diagnostic),
) -> Result<Output> {
    ACTIVE
        .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            (n < 2).then_some(n + 1)
        })
        .map_err(|_| {
            Error::Sandbox(
                "preparation capacity exhausted (at most two helpers per process)".into(),
            )
        })?;
    let _permit = Permit;
    let mut source_dir = None;
    let request = match request()? {
        Request::Source {
            source,
            name,
            options,
        } => {
            let dir = SourceDirectory(super::private_dir()?);
            std::fs::write(dir.0.join("package.json"), "{}")?;
            std::fs::write(dir.0.join(&name), source)?;
            let path = dir.0.join(name);
            source_dir = Some(dir);
            Request::Bundle { path, options }
        }
        other => other,
    };
    let _source_dir = source_dir;
    let input = budget::encode(&request, MAX_WIRE_BYTES)?;
    let exe = EXECUTABLE
        .with(|slot| slot.borrow().clone())
        .or_else(|| std::env::var_os("SUGARBUN_CLI").map(PathBuf::from))
        .ok_or_else(|| Error::Sandbox("preparation requires a matching sugarbun CLI; set SUGARBUN_CLI or use prepare::with_executable".into()))?;
    use std::os::fd::AsRawFd;
    let (_liveness, child_liveness) = std::os::unix::net::UnixStream::pair()?;
    let lifetime_fd = child_liveness.as_raw_fd();
    let mut cmd = Command::new(exe);
    cmd.env("RAYON_NUM_THREADS", "2")
        .arg("--prepare-helper")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(dir) = &_source_dir {
        cmd.arg(&dir.0);
    }
    // Keep the host's HOME for project-root discovery. No guest code executes
    // here; package-manager hooks are never invoked by the bundler.
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
    unsafe {
        cmd.pre_exec(move || {
            if lifetime_fd == 4 {
                if libc::fcntl(4, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            } else if libc::dup2(lifetime_fd, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            for (resource, cap) in [(libc::RLIMIT_CPU, 30), (libc::RLIMIT_CORE, 0)] {
                let limit = libc::rlimit {
                    rlim_cur: cap,
                    rlim_max: cap,
                };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            #[cfg(target_os = "linux")]
            {
                let limit = libc::rlimit {
                    rlim_cur: 2 * 1024 * 1024 * 1024,
                    rlim_max: 2 * 1024 * 1024 * 1024,
                };
                if libc::setrlimit(libc::RLIMIT_AS, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().map_err(|e| {
        Error::Sandbox(format!(
            "starting preparation helper: {e}; set SUGARBUN_CLI to the matching sugarbun executable"
        ))
    })?;
    drop(child_liveness);
    let pid = child.id() as libc::pid_t;
    crate::supervisor::ACTIVE.lock().unwrap().push(pid);
    let _active = ActiveHelper(pid);
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    // Scoped threads are always joined after killing/reaping the helper. No
    // detached parser or pipe reader survives timeout or output overflow.
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(&input));
        let reader = scope.spawn(move || budget::stream(stdout, MAX_WIRE_BYTES));
        let deadline = Instant::now() + TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => (),
                Err(e) => break Err(Error::Io(e)),
            }
            let memory = crate::supervisor::resident_bytes(pid).is_some_and(|n| n > MEMORY_BYTES);
            if memory || Instant::now() >= deadline {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
                let _ = child.wait();
                break Err(Error::Sandbox(
                    if memory {
                        "preparation exceeded 512 MiB memory budget"
                    } else {
                        "preparation exceeded 30s deadline"
                    }
                    .into(),
                ));
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        // Close pipes on every failure, including try_wait errors.
        if status.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = writer.join();
        let bytes = reader
            .join()
            .map_err(|_| Error::Sandbox("preparation reader failed".into()))??;
        let status = status?;
        if !status.success() {
            return Err(Error::Sandbox(format!(
                "preparation helper failed ({status}); use the matching sugarbun CLI via SUGARBUN_CLI"
            )));
        }
        let response: Response = serde_json::from_slice(&bytes)
            .map_err(|e| Error::Sandbox(format!("invalid preparation response: {e}")))?;
        for d in &response.diagnostics {
            report(d);
        }
        response.result.map_err(Into::into)
    })
}

/// Internal CLI entry point. Embedders should set SUGARBUN_CLI, not invoke this.
pub fn helper_main() -> ! {
    IN_HELPER.store(true, Ordering::Relaxed);
    // EOF covers parent death before or after exec on both Linux and macOS.
    // Unlike an uncatchable PDEATHSIG this also permits private-source cleanup
    // after a SIGKILL of the embedding process.
    let scratch = std::env::args_os().nth(2).map(PathBuf::from);
    std::thread::spawn(move || {
        use std::io::Read;
        use std::os::fd::FromRawFd;
        let mut channel = unsafe { std::os::unix::net::UnixStream::from_raw_fd(4) };
        let _ = channel.read(&mut [0]);
        if let Some(path) = scratch {
            let base = std::fs::canonicalize(std::env::temp_dir()).ok();
            if path.parent() == base.as_deref()
                && path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("sugarbun-src-"))
            {
                let _ = std::fs::remove_dir_all(path);
            }
        }
        std::process::exit(5);
    });
    let mut diagnostics = Vec::new();
    let result = (|| -> Result<Output> {
        let bytes = budget::stream(std::io::stdin(), MAX_WIRE_BYTES)?;
        let request: Request =
            serde_json::from_slice(&bytes).map_err(|e| Error::Usage(e.to_string()))?;
        let mut report = |d: &Diagnostic| diagnostics.push(d.clone());
        match request {
            Request::Bundle { path, options } => {
                super::prepare_source_as(&path, &options, &mut report).map(Output::Bundle)
            }
            Request::Source {
                source,
                name,
                options,
            } => super::prepare_string(&source, &name, &options, &mut report).map(Output::Bundle),
            Request::Check { code, map } => {
                super::check_script(&code, map.as_deref(), &mut report).map(|()| Output::Checked)
            }
            Request::Inspect {
                source,
                name,
                modules,
            } => Ok(Output::Inspection(crate::toolkit::inspect_source_with(
                &source, &name, &modules,
            ))),
            Request::InspectPath { path, modules } => {
                crate::toolkit::inspect_path(&path, &modules).map(Output::Inspection)
            }
            Request::Artifact { bytes, name } => {
                crate::artifact::parse_sugar(bytes.as_bytes(), &name).map(Output::Bundle)
            }
            Request::ArtifactPath { path } => {
                crate::artifact::read_sugar(&path).map(Output::Bundle)
            }
        }
    })();
    let response = Response {
        result: result.map_err(Into::into),
        diagnostics,
    };
    let ok = serde_json::to_writer(std::io::stdout(), &response).is_ok();
    std::process::exit(if ok { 0 } else { 5 });
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    #[test]
    fn saturated_admission_does_not_build_or_clone_the_request() {
        // Other library tests use in-process parsing under cfg(test); this
        // test alone exercises the process admission counter.
        ACTIVE.store(2, Ordering::SeqCst);
        let result = request(|| panic!("request allocated before admission"), &mut |_| {});
        ACTIVE.store(0, Ordering::SeqCst);
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("capacity exhausted")
        );
    }
}
