//! Kernel confinement for disposable Linux/macOS workers, never the embedding host.
//!
//! `strict` is the Linux/macOS default. `SUGARBUN_CONFINEMENT=compat` is an explicit
//! opt-out for kernels/deployments without the required facilities. There is no
//! best-effort fallback: a partially installed strict policy is a startup error.

use serde::Serialize;

pub const ENV: &str = "SUGARBUN_CONFINEMENT";

#[derive(Debug, Serialize)]
pub struct Report {
    pub mode: String,
    pub supported: bool,
    pub available: bool,
    pub seccomp: bool,
    pub network_namespace: bool,
    pub landlock: bool,
    pub seatbelt: bool,
    pub error: Option<String>,
}

/// Install only in a freshly exec'd, single-threaded disposable process.
/// The caller must exit on failure; installation is irreversible.
pub fn install() -> Result<Report, String> {
    let mode = std::env::var(ENV).unwrap_or_else(|_| "strict".into());
    let supported = cfg!(all(
        any(target_os = "linux", target_os = "macos"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ));
    let mut report = Report {
        mode: mode.clone(),
        supported,
        available: false,
        seccomp: false,
        network_namespace: false,
        landlock: false,
        seatbelt: false,
        error: None,
    };
    if mode != "strict" && mode != "compat" {
        return Err(format!("{ENV} must be strict or compat"));
    }
    if !cfg!(any(target_os = "linux", target_os = "macos")) {
        report.mode = "unsupported".into();
        return Ok(report);
    }
    if mode == "compat" {
        return Ok(report);
    }
    if !supported {
        return Err("Worker confinement supports only x86_64 and aarch64".into());
    }
    #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
    linux::install().map_err(|e| format!("strict Linux confinement: {e}; no guest code was run. Use a host with user/network namespaces, Landlock ABI >=3 and seccomp, or explicitly opt out with {ENV}=compat"))?;
    #[cfg(target_os = "macos")]
    macos::install().map_err(|e| format!("strict macOS confinement: {e}; no guest code was run. Seatbelt is required, or explicitly opt out with {ENV}=compat"))?;
    report.available = true;
    report.seccomp = cfg!(target_os = "linux");
    report.network_namespace = cfg!(target_os = "linux");
    report.landlock = cfg!(target_os = "linux");
    report.seatbelt = cfg!(target_os = "macos");
    Ok(report)
}

/// Run the actual setup in a separate executable. Never changes the caller's
/// credentials, namespace, privileges, or syscall/filesystem policy.
pub fn probe(exe: &std::path::Path) -> serde_json::Value {
    probe_with_timeout(exe, std::time::Duration::from_secs(5))
}

fn probe_with_timeout(exe: &std::path::Path, timeout: std::time::Duration) -> serde_json::Value {
    let result = (|| -> std::io::Result<_> {
        use std::io::Read;
        use std::os::fd::AsRawFd;
        use std::process::Stdio;
        use std::time::{Duration, Instant};
        let mut child = std::process::Command::new(exe)
            .arg("--confinement-probe")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                result => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(result.err().unwrap_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "confinement probe timed out",
                        )
                    }));
                }
            }
        };
        // The trusted probe writes only a small report. Never block on a pipe
        // retained by a descendant or allocate unbounded diagnostic output.
        fn capture(pipe: impl Read + AsRawFd) -> std::io::Result<Vec<u8>> {
            let fd = pipe.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                return Err(std::io::Error::last_os_error());
            }
            let mut bytes = Vec::new();
            match pipe.take(64 * 1024).read_to_end(&mut bytes) {
                Ok(_) => Ok(bytes),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(bytes),
                Err(e) => Err(e),
            }
        }
        Ok((
            status,
            capture(child.stdout.take().unwrap())?,
            capture(child.stderr.take().unwrap())?,
        ))
    })();
    match result {
        Ok((status, stdout, _)) if status.success() => {
            serde_json::from_slice(&stdout).unwrap_or_else(|e| probe_error(e.to_string()))
        }
        Ok((_, _, stderr)) => probe_error(String::from_utf8_lossy(&stderr).trim().to_string()),
        Err(e) => probe_error(e.to_string()),
    }
}

fn probe_error(message: String) -> serde_json::Value {
    serde_json::json!({"mode": std::env::var(ENV).unwrap_or_else(|_| "strict".into()),
        "available": false, "seccomp": false, "network_namespace": false, "landlock": false, "seatbelt": false,
        "error": message})
}

#[cfg(test)]
mod tests {
    #[test]
    fn stalled_probe_is_killed_and_reaped() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::{Duration, Instant};
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("probe");
        let pid_file = dir.path().join("pid");
        std::fs::write(
            &exe,
            format!(
                "#!/bin/sh\necho $$ > '{}'\nexec sleep 60\n",
                pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o700)).unwrap();
        let start = Instant::now();
        let report = super::probe_with_timeout(&exe, Duration::from_secs(2));
        assert_eq!(report["available"], false);
        assert_eq!(report["error"], "confinement probe timed out");
        assert!(start.elapsed() < Duration::from_secs(5));
        let pid: libc::pid_t = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux {
    use std::io;

    fn check(rc: libc::c_long, step: &str) -> Result<(), String> {
        if rc < 0 {
            Err(format!("{step}: {}", io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    pub(super) fn install() -> Result<(), String> {
        // All inherited descriptors beyond the protocol channel are authority
        // that Landlock cannot revoke. The parent promises fd 0=null, 1/2=pipes,
        // 3=protocol. close_range is Linux >=5.9 (Landlock >=6.2 is required).
        check(
            unsafe { libc::syscall(libc::SYS_close_range, 4u32, u32::MAX, 0u32) },
            "close inherited descriptors",
        )?;
        let parent_pid = unsafe { libc::getppid() };
        let mut death_signal: libc::c_int = 0;
        check(
            unsafe { libc::prctl(libc::PR_GET_PDEATHSIG, &mut death_signal, 0, 0, 0) } as _,
            "read parent-death signal",
        )?;
        let uid = unsafe { libc::getuid() };
        let gid = unsafe { libc::getgid() };
        check(
            unsafe { libc::unshare(libc::CLONE_NEWUSER) } as _,
            "create user namespace",
        )?;
        // Deny setgroups before gid_map; otherwise an unprivileged caller
        // cannot write the map. Namespace creation precedes no_new_privs.
        std::fs::write("/proc/self/setgroups", "deny")
            .map_err(|e| format!("deny setgroups: {e}"))?;
        std::fs::write("/proc/self/uid_map", format!("0 {uid} 1\n"))
            .map_err(|e| format!("uid map: {e}"))?;
        std::fs::write("/proc/self/gid_map", format!("0 {gid} 1\n"))
            .map_err(|e| format!("gid map: {e}"))?;
        check(
            unsafe { libc::unshare(libc::CLONE_NEWNET) } as _,
            "create empty network namespace",
        )?;
        // No interfaces are configured, including loopback. Drop namespace
        // capabilities before executing guest code; seccomp also denies all
        // namespace, mount, capability and process-control operations.
        #[repr(C)]
        struct CapHeader {
            version: u32,
            pid: i32,
        }
        let header = CapHeader {
            version: 0x20080522,
            pid: 0,
        };
        let data = [0u32; 6];
        check(
            unsafe { libc::syscall(libc::SYS_capset, &header, data.as_ptr()) },
            "drop capabilities",
        )?;
        // Credential changes can clear parent-death notification. Restore it
        // after mapping/drop and close the parent-exit race before filtering.
        if death_signal != 0 {
            check(
                unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, death_signal, 0, 0, 0) } as _,
                "restore parent-death signal",
            )?;
            if unsafe { libc::getppid() } != parent_pid {
                return Err("supervisor exited during namespace setup".into());
            }
        }
        check(
            unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } as _,
            "no_new_privs",
        )?;
        // Nono owns the Landlock policy. Use its prepared raw apply path:
        // every selected rule must install successfully, with no partial/best-
        // effort enforcement accepted. Keep our stricter syscall/network layers.
        let abi = nono::Sandbox::detect_abi().map_err(|e| e.to_string())?;
        if !abi.has_truncate() || !abi.has_refer() {
            return Err("Landlock ABI >=3 required".into());
        }
        let caps = nono::CapabilitySet::new()
            .allow_file("/dev/urandom", nono::AccessMode::Read)
            .and_then(|c| c.allow_file("/proc/self/maps", nono::AccessMode::Read))
            .map_err(|e| e.to_string())?;
        let policy = nono::Sandbox::prepare_seccomp_with_abi(
            &caps,
            &abi,
            nono::sandbox::SeccompOpts::external_tcp(),
        )
        .map_err(|e| e.to_string())?;
        policy.apply_raw().map_err(|e| {
            format!(
                "Nono Landlock {:?}: {}",
                e.stage(),
                io::Error::from_raw_os_error(e.errno())
            )
        })?;
        // Nono's Read includes Execute; stack a no-execute layer so its read
        // grant is not an executable grant even before our seccomp filter.
        nono::Sandbox::restrict_execute(&[] as &[&std::path::Path]).map_err(|e| e.to_string())?;
        drop(policy);
        seccomp()
    }

    fn seccomp() -> Result<(), String> {
        // Classic BPF uses offsets into struct seccomp_data: nr=0, arch=4,
        // args[0]=16. Validate ABI before interpreting syscall numbers, so
        // x32/compat entry points cannot bypass the native allowlist.
        const LD: u16 = 0x20;
        const JEQ: u16 = 0x15;
        const RET: u16 = 0x06;
        const AND: u16 = 0x54;
        const ALLOW: u32 = 0x7fff0000;
        const DENY: u32 = 0x00050000 | libc::EPERM as u32;
        #[cfg(target_arch = "x86_64")]
        const ARCH: u32 = 0xc000003e;
        #[cfg(target_arch = "aarch64")]
        const ARCH: u32 = 0xc00000b7;
        let ins = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
        let mut p = vec![
            ins(LD, 0, 0, 4),
            ins(JEQ, 1, 0, ARCH),
            ins(RET, 0, 0, 0x80000000),
            ins(LD, 0, 0, 0),
        ];
        // clone3's pointer argument cannot be inspected by BPF. ENOSYS makes
        // libc use clone, whose flags we can restrict to same-process threads.
        p.extend([
            ins(JEQ, 0, 1, libc::SYS_clone3 as u32),
            ins(RET, 0, 0, 0x00050000 | libc::ENOSYS as u32),
        ]);
        // Scheduler targets are deliberately invisible. ESRCH lets WebKit
        // treat an unavailable thread QoS hint as a no-op without emitting
        // spurious guest stderr. No scheduling operation reaches the kernel.
        p.extend([
            ins(JEQ, 0, 1, libc::SYS_sched_setattr as u32),
            ins(RET, 0, 0, 0x00050000 | libc::ESRCH as u32),
        ]);
        let thread_flags = libc::CLONE_VM
            | libc::CLONE_FS
            | libc::CLONE_FILES
            | libc::CLONE_SIGHAND
            | libc::CLONE_THREAD
            | libc::CLONE_SYSVSEM
            | libc::CLONE_SETTLS
            | libc::CLONE_PARENT_SETTID
            | libc::CLONE_CHILD_CLEARTID
            | libc::CLONE_CHILD_SETTID;
        let required = libc::CLONE_VM | libc::CLONE_SIGHAND | libc::CLONE_THREAD;
        p.extend([
            ins(JEQ, 0, 12, libc::SYS_clone as u32),
            ins(LD, 0, 0, 20),
            ins(JEQ, 1, 0, 0),
            ins(RET, 0, 0, DENY),
            ins(LD, 0, 0, 16),
            ins(AND, 0, 0, !(thread_flags as u32)),
            ins(JEQ, 1, 0, 0),
            ins(RET, 0, 0, DENY),
            ins(LD, 0, 0, 16),
            ins(AND, 0, 0, required as u32),
            ins(JEQ, 0, 1, required as u32),
            ins(RET, 0, 0, ALLOW),
            ins(RET, 0, 0, DENY),
        ]);
        // Argument-filtered operations must terminate their branch: loading
        // an argument clobbers the syscall-number accumulator.
        for (nr, offset, values) in [
            (
                libc::SYS_fcntl,
                24,
                vec![
                    libc::F_DUPFD as u32,
                    libc::F_DUPFD_CLOEXEC as u32,
                    libc::F_GETFD as u32,
                    libc::F_SETFD as u32,
                    libc::F_GETFL as u32,
                    libc::F_SETFL as u32,
                ],
            ),
            (libc::SYS_prlimit64, 16, vec![0]),
            (
                libc::SYS_prctl,
                16,
                vec![
                    libc::PR_SET_NAME as u32,
                    libc::PR_GET_NAME as u32,
                    libc::PR_GET_NO_NEW_PRIVS as u32,
                ],
            ),
            (libc::SYS_tgkill, 16, vec![unsafe { libc::getpid() } as u32]),
        ] {
            p.push(ins(JEQ, 0, (values.len() * 2 + 2) as u8, nr as u32));
            p.push(ins(LD, 0, 0, offset));
            for value in values {
                p.extend([ins(JEQ, 0, 1, value), ins(RET, 0, 0, ALLOW)]);
            }
            p.push(ins(RET, 0, 0, DENY));
        }
        #[allow(unused_mut)]
        let mut allowed = vec![
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_readv,
            libc::SYS_writev,
            libc::SYS_close,
            libc::SYS_fstat,
            libc::SYS_lseek,
            libc::SYS_pread64,
            libc::SYS_mmap,
            libc::SYS_mprotect,
            libc::SYS_munmap,
            libc::SYS_mremap,
            libc::SYS_madvise,
            libc::SYS_brk,
            libc::SYS_membarrier,
            libc::SYS_rt_sigaction,
            libc::SYS_rt_sigprocmask,
            libc::SYS_rt_sigreturn,
            libc::SYS_rt_sigsuspend,
            libc::SYS_rt_sigpending,
            libc::SYS_rt_sigtimedwait,
            libc::SYS_sigaltstack,
            libc::SYS_futex,
            libc::SYS_set_robust_list,
            libc::SYS_rseq,
            libc::SYS_sched_yield,
            libc::SYS_sched_getaffinity,
            libc::SYS_clock_gettime,
            libc::SYS_clock_getres,
            libc::SYS_clock_nanosleep,
            libc::SYS_nanosleep,
            libc::SYS_gettimeofday,
            libc::SYS_getrandom,
            libc::SYS_getpid,
            libc::SYS_gettid,
            libc::SYS_getppid,
            libc::SYS_getuid,
            libc::SYS_geteuid,
            libc::SYS_getgid,
            libc::SYS_getegid,
            libc::SYS_exit,
            libc::SYS_exit_group,
            libc::SYS_restart_syscall,
            // Opens are still denied by Landlock; metadata queries do not
            // disclose file contents. JSC probes host configuration this way.
            libc::SYS_openat,
            // access(3) is faccessat/faccessat2 on aarch64 (x86_64 also has
            // SYS_access, below). Existence/permission answers only.
            libc::SYS_faccessat,
            libc::SYS_faccessat2,
            libc::SYS_newfstatat,
            libc::SYS_statx,
            libc::SYS_readlinkat,
            libc::SYS_getcwd,
            libc::SYS_uname,
            libc::SYS_dup,
            libc::SYS_dup3,
            libc::SYS_sendto,
            libc::SYS_recvfrom,
            libc::SYS_shutdown,
            libc::SYS_getsockopt,
            libc::SYS_pipe2,
            libc::SYS_eventfd2,
            libc::SYS_epoll_create1,
            libc::SYS_epoll_ctl,
            libc::SYS_epoll_pwait,
            libc::SYS_epoll_pwait2,
            libc::SYS_timerfd_create,
            libc::SYS_timerfd_gettime,
            libc::SYS_timerfd_settime,
            libc::SYS_ppoll,
            libc::SYS_pselect6,
            libc::SYS_getrusage,
            libc::SYS_sysinfo,
        ];
        #[cfg(target_arch = "x86_64")]
        allowed.extend([
            libc::SYS_poll,
            libc::SYS_select,
            libc::SYS_dup2,
            libc::SYS_open,
            libc::SYS_stat,
            libc::SYS_lstat,
            libc::SYS_readlink,
            libc::SYS_access,
            libc::SYS_arch_prctl,
            libc::SYS_getrlimit,
            libc::SYS_time,
        ]);
        allowed.sort_unstable();
        allowed.dedup();
        for nr in allowed {
            p.extend([ins(JEQ, 0, 1, nr as u32), ins(RET, 0, 0, ALLOW)]);
        }
        p.push(ins(RET, 0, 0, DENY));
        let prog = libc::sock_fprog {
            len: p.len() as u16,
            filter: p.as_mut_ptr(),
        };
        check(
            unsafe { libc::syscall(libc::SYS_seccomp, 1u32, 0u32, &prog) },
            "install seccomp filter",
        )
    }
}

#[cfg(target_os = "macos")]
mod macos {
    pub(super) fn install() -> Result<(), String> {
        // Inherited open files/sockets are authority the new profile cannot
        // reliably revoke. Enumerate actual descriptors, including ones above a
        // subsequently lowered rlimit, before creating the policy or JSC threads.
        let fds = std::fs::read_dir("/dev/fd")
            .map_err(|e| format!("enumerate inherited descriptors: {e}"))?
            .map(|entry| {
                entry
                    .map_err(|e| e.to_string())?
                    .file_name()
                    .to_string_lossy()
                    .parse::<i32>()
                    .map_err(|e| e.to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        for fd in fds.into_iter().filter(|fd| *fd > 3) {
            unsafe {
                libc::close(fd);
            }
            // A close error (including EINTR) must never leave usable inherited
            // authority. The directory iterator's own fd is already closed.
            if unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0
                || std::io::Error::last_os_error().raw_os_error() != Some(libc::EBADF)
            {
                return Err(format!("inherited descriptor {fd} did not close"));
            }
        }
        let mut caps = nono::CapabilitySet::new()
            .block_network()
            .block_dns()
            .allow_file("/dev/urandom", nono::AccessMode::Read)
            .map_err(|e| e.to_string())?;
        // Nono defaults suit command runners, including fork, Mach service
        // lookup and shared memory. This disposable JSC worker needs none of
        // those ambient authorities. Specific grants need specific denies;
        // a broad wildcard deny does not override every narrower Nono rule.
        // No extensions or dynamic OS grants.
        for rule in [
            "(deny process-fork)",
            "(deny process-exec*)",
            "(deny process-exec* (literal \"/dev/urandom\"))",
            "(deny file-map-executable (literal \"/dev/urandom\"))",
            "(deny mach-lookup)",
            "(deny mach-per-user-lookup)",
            "(deny mach-task-name)",
            "(deny ipc-posix*)",
            "(deny ipc-posix-shm-read-data)",
            "(deny ipc-posix-shm-write-data)",
            "(deny ipc-posix-shm-write-create)",
            "(deny file-ioctl)",
            "(deny file-ioctl (literal \"/dev/urandom\"))",
            "(deny pseudo-tty)",
            "(deny system-fsctl)",
            "(deny file-read-data (literal \"/\"))",
        ] {
            caps = caps.platform_rule(rule).map_err(|e| e.to_string())?;
        }
        nono::Sandbox::apply_auto(&caps).map_err(|e| e.to_string())
    }
}
