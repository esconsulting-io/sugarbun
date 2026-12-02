//! Native boundary regression. Run only in a disposable Linux/macOS process:
//! cargo run -p sugarbun --example native_confinement
//! Unlike JS permission tests these call the kernel directly after confinement.
#[cfg(target_os = "linux")]
fn main() {
    use std::io::Write;
    if let Some(mode) = std::env::args().nth(1) {
        verify_nono_execute_layer(mode == "--nono-deny-exec");
        return;
    }
    // Prove why the extra execute layer is required: Nono Read alone permits
    // executing readable system binaries; our stacked layer must reject it.
    for mode in ["--nono-read-exec", "--nono-deny-exec"] {
        assert!(
            std::process::Command::new(std::env::current_exe().unwrap())
                .arg(mode)
                .status()
                .unwrap()
                .success()
        );
    }
    use std::os::fd::AsRawFd;
    let parent = unsafe { libc::getppid() }.max(1);
    let namespace = std::fs::read_link("/proc/self/ns/net").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret");
    std::fs::write(&secret, "host secret").unwrap();
    let sockets = std::os::unix::net::UnixStream::pair().unwrap();
    assert_eq!(sockets.0.as_raw_fd(), 3);
    let file = std::fs::File::open(&secret).unwrap();
    // Explicitly non-CLOEXEC, well above the protocol fd: native embedders may
    // have descriptors that Rust's normal CLOEXEC default does not protect.
    let leaked = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 100) };
    assert!(leaked >= 100);
    let leaked_socket = unsafe { libc::fcntl(sockets.0.as_raw_fd(), libc::F_DUPFD, 110) };
    assert!(leaked_socket >= 110);
    // Installation deliberately closes these raw descriptors. Avoid Rust
    // ownership cleanup closing a reused descriptor if an assertion fails.
    std::mem::forget(file);
    std::mem::forget(sockets);
    let report = match sugarbun::confinement::install() {
        Ok(report) => report,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(77);
        }
    };
    assert!(
        report.available,
        "native boundary test requires strict mode"
    );
    assert_ne!(namespace, std::fs::read_link("/proc/self/ns/net").unwrap());
    assert_eq!(unsafe { libc::fcntl(leaked, libc::F_GETFD) }, -1);
    assert_eq!(unsafe { libc::fcntl(leaked_socket, libc::F_GETFD) }, -1);
    let denied = |result: libc::c_long| {
        assert_eq!(result, -1);
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap();
        assert!(
            [libc::EPERM, libc::EACCES].contains(&errno),
            "unexpected errno {errno}"
        );
    };
    unsafe {
        denied(libc::syscall(
            libc::SYS_socket,
            libc::AF_INET,
            libc::SOCK_STREAM,
            0,
        ));
        denied(libc::syscall(
            libc::SYS_socket,
            libc::AF_UNIX,
            libc::SOCK_STREAM,
            0,
        ));
        denied(libc::syscall(
            libc::SYS_connect,
            3,
            std::ptr::null::<u8>(),
            0,
        ));
        // A permitted exec must fail the overall probe, not replace it with
        // a successful process before the remaining assertions run.
        let argv = [c"/bin/false".as_ptr(), std::ptr::null()];
        let envp: [*const libc::c_char; 1] = [std::ptr::null()];
        denied(libc::syscall(
            libc::SYS_execve,
            c"/bin/false".as_ptr(),
            argv.as_ptr(),
            envp.as_ptr(),
        ));
        denied(libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0));
        denied(libc::syscall(libc::SYS_unshare, libc::CLONE_NEWNET));
        denied(libc::syscall(libc::SYS_setns, -1, 0));
        denied(libc::syscall(libc::SYS_ptrace, 0, 0, 0, 0));
        denied(libc::syscall(libc::SYS_io_uring_setup, 1, 0));
        denied(libc::syscall(
            libc::SYS_process_vm_readv,
            parent,
            0,
            0,
            0,
            0,
            0,
        ));
        denied(libc::syscall(
            libc::SYS_execveat,
            -1,
            c"/bin/false".as_ptr(),
            argv.as_ptr(),
            envp.as_ptr(),
            0,
        ));
        denied(libc::syscall(libc::SYS_kill, parent, 0));
        denied(libc::syscall(libc::SYS_tgkill, parent, parent, 0));
        denied(libc::syscall(
            libc::SYS_prlimit64,
            parent,
            libc::RLIMIT_NOFILE,
            0,
            0,
        ));
        denied(libc::syscall(libc::SYS_fcntl, 3, libc::F_SETOWN, parent));
        #[cfg(target_arch = "x86_64")]
        denied(libc::syscall(libc::SYS_getpid | 0x40000000)); // x32 ABI
    }
    let other_maps = format!("/proc/{parent}/maps");
    for path in [
        &secret,
        std::path::Path::new("/etc/passwd"),
        std::path::Path::new("/proc/self/environ"),
        std::path::Path::new("/proc/self/mem"),
        std::path::Path::new("/proc/self/stat"),
        std::path::Path::new(&other_maps),
        std::path::Path::new("/dev/null"),
    ] {
        assert!(
            std::fs::read(path).is_err(),
            "direct read escaped: {}",
            path.display()
        );
        assert!(std::fs::OpenOptions::new().write(true).open(path).is_err());
    }
    for path in ["/dev/urandom", "/proc/self/maps"] {
        assert!(
            std::fs::File::open(path).is_ok(),
            "required runtime read: {path}"
        );
        // No bytes are written, even if a regression permits opening.
        assert!(std::fs::OpenOptions::new().write(true).open(path).is_err());
        assert!(
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(path)
                .is_err()
        );
    }
    // Existence/permission checks are metadata, like stat: glibc's access(3)
    // uses faccessat/faccessat2 on aarch64, so both architectures must allow
    // them. They answer the query only; Landlock above still denies contents.
    let secret_c = std::ffi::CString::new(secret.as_os_str().as_encoded_bytes()).unwrap();
    for nr in [libc::SYS_faccessat, libc::SYS_faccessat2] {
        let result = unsafe { libc::syscall(nr, libc::AT_FDCWD, secret_c.as_ptr(), libc::F_OK, 0) };
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
        assert!(
            result == 0 || errno == libc::ENOSYS,
            "metadata query {nr} was denied: errno {errno}"
        );
    }
    assert!(std::fs::write(dir.path().join("created"), "escape").is_err());
    assert!(std::fs::remove_file(&secret).is_err());
    assert!(std::process::Command::new("/bin/true").status().is_err());
    // Thread creation remains useful; all descendants inherit both policies.
    std::thread::spawn(|| {
        assert!(std::fs::read("/etc/passwd").is_err());
        assert!(std::net::TcpStream::connect("127.0.0.1:80").is_err());
        42
    })
    .join()
    .map(|value| assert_eq!(value, 42))
    .unwrap();
    let ctx = sugarbun::engine::Context::new().unwrap();
    let value = ctx.eval("JSON.stringify([1+1, new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0])) instanceof WebAssembly.Module])", "native-confinement-test").unwrap();
    assert_eq!(value.to_string_lossy(), "[2,true]");
    std::io::stdout()
        .write_all(
            b"native confinement: all syscall negatives and JSC/Wasm/thread positives passed\n",
        )
        .unwrap();
    // Do not let TempDir cleanup mask the intentional filesystem denial.
    std::process::exit(0);
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {
    eprintln!("native confinement verification requires Linux or macOS");
    std::process::exit(77);
}

#[cfg(target_os = "macos")]
fn main() {
    use std::os::fd::AsRawFd;
    let parent = unsafe { libc::getppid() };
    unsafe extern "C" {
        static bootstrap_port: libc::mach_port_t;
        static mach_task_self_: libc::mach_port_t;
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
        fn bootstrap_look_up(
            port: libc::mach_port_t,
            name: *const libc::c_char,
            service: *mut libc::mach_port_t,
        ) -> libc::kern_return_t;
    }
    let mut service = 0;
    assert_eq!(
        unsafe {
            bootstrap_look_up(
                bootstrap_port,
                c"com.apple.cfprefsd.daemon".as_ptr(),
                &mut service,
            )
        },
        0
    );
    unsafe {
        mach_port_deallocate(mach_task_self_, service);
    }
    let shared_name =
        std::ffi::CString::new(format!("/sugarbun-negative-{}", std::process::id())).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("secret");
    std::fs::write(&secret, "host secret").unwrap();
    let sockets = std::os::unix::net::UnixStream::pair().unwrap();
    assert_eq!(sockets.0.as_raw_fd(), 3);
    let file = std::fs::File::open(&secret).unwrap();
    let leaked = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 100) };
    let leaked_socket = unsafe { libc::fcntl(sockets.0.as_raw_fd(), libc::F_DUPFD, 110) };
    assert!(leaked >= 100 && leaked_socket >= 110);
    std::mem::forget(file);
    std::mem::forget(sockets);
    // Lowering the soft limit must not hide already-open high descriptors.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit), 0);
        limit.rlim_cur = 64;
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &limit), 0);
    }
    let report = sugarbun::confinement::install().unwrap();
    assert!(report.available && report.seatbelt);
    assert!(!report.seccomp && !report.network_namespace && !report.landlock);
    assert_eq!(unsafe { libc::fcntl(leaked, libc::F_GETFD) }, -1);
    assert_eq!(unsafe { libc::fcntl(leaked_socket, libc::F_GETFD) }, -1);
    #[track_caller]
    fn denied(result: i32) {
        assert_eq!(result, -1);
        let errno = std::io::Error::last_os_error().raw_os_error().unwrap();
        assert!(
            [libc::EPERM, libc::EACCES].contains(&errno),
            "unexpected errno {errno}"
        );
    }
    assert_ne!(
        unsafe {
            bootstrap_look_up(
                bootstrap_port,
                c"com.apple.cfprefsd.daemon".as_ptr(),
                &mut service,
            )
        },
        0,
        "Mach service lookup escaped"
    );
    unsafe {
        // Seatbelt mediates socket use, not all socket allocation. Require a
        // policy-denied errno, not a connection failure from an absent server.
        for family in [libc::AF_INET, libc::AF_INET6] {
            let fd = libc::socket(family, libc::SOCK_STREAM, 0);
            if fd < 0 {
                denied(fd);
                continue;
            }
            if family == libc::AF_INET {
                let addr = libc::sockaddr_in {
                    sin_len: 16,
                    sin_family: libc::AF_INET as u8,
                    sin_port: 9u16.to_be(),
                    sin_addr: libc::in_addr {
                        s_addr: u32::from_ne_bytes([127, 0, 0, 1]),
                    },
                    sin_zero: [0; 8],
                };
                denied(libc::connect(
                    fd,
                    (&addr as *const libc::sockaddr_in).cast(),
                    16,
                ));
                denied(libc::bind(
                    fd,
                    (&addr as *const libc::sockaddr_in).cast(),
                    16,
                ));
            } else {
                let addr = libc::sockaddr_in6 {
                    sin6_len: 28,
                    sin6_family: libc::AF_INET6 as u8,
                    sin6_port: 9u16.to_be(),
                    sin6_flowinfo: 0,
                    sin6_addr: libc::in6_addr {
                        s6_addr: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
                    },
                    sin6_scope_id: 0,
                };
                denied(libc::connect(
                    fd,
                    (&addr as *const libc::sockaddr_in6).cast(),
                    28,
                ));
                denied(libc::bind(
                    fd,
                    (&addr as *const libc::sockaddr_in6).cast(),
                    28,
                ));
            }
            libc::close(fd);
        }
        let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
        if fd >= 0 {
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            addr.sun_family = libc::AF_UNIX as u8;
            addr.sun_len = std::mem::size_of_val(&addr) as u8;
            let path = b"/var/run/mDNSResponder\0";
            std::ptr::copy_nonoverlapping(
                path.as_ptr(),
                addr.sun_path.as_mut_ptr().cast(),
                path.len(),
            );
            denied(libc::connect(
                fd,
                (&addr as *const libc::sockaddr_un).cast(),
                std::mem::size_of_val(&addr) as _,
            ));
            libc::close(fd);
        } else {
            denied(fd);
        }
        denied(libc::kill(parent, 0));
        let child = libc::fork();
        if child == 0 {
            libc::_exit(99);
        }
        if child > 0 {
            libc::waitpid(child, std::ptr::null_mut(), 0);
        }
        denied(child);
        let argv = [c"/usr/bin/false".as_ptr(), std::ptr::null()];
        denied(libc::execve(
            c"/usr/bin/false".as_ptr(),
            argv.as_ptr(),
            [std::ptr::null()].as_ptr(),
        ));
        denied(libc::shm_open(
            shared_name.as_ptr(),
            libc::O_CREAT | libc::O_RDWR,
            0o600,
        ));
    }
    for path in [
        &secret,
        std::path::Path::new("/etc/passwd"),
        std::path::Path::new("/dev/null"),
    ] {
        assert!(
            std::fs::read(path).is_err(),
            "direct read escaped: {}",
            path.display()
        );
        assert!(std::fs::OpenOptions::new().write(true).open(path).is_err());
    }
    assert!(std::fs::read_dir("/").is_err());
    assert!(std::fs::File::open("/dev/urandom").is_ok());
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/urandom")
            .is_err()
    );
    assert!(std::fs::write(dir.path().join("created"), "escape").is_err());
    assert!(std::fs::remove_file(&secret).is_err());
    assert!(
        std::process::Command::new("/usr/bin/true")
            .status()
            .is_err()
    );
    std::thread::spawn(|| {
        assert!(std::fs::read("/etc/passwd").is_err());
        assert!(std::net::TcpStream::connect("127.0.0.1:80").is_err());
        42
    })
    .join()
    .map(|value| assert_eq!(value, 42))
    .unwrap();
    let ctx = sugarbun::engine::Context::new().unwrap();
    let value = ctx.eval("JSON.stringify([1+1, new WebAssembly.Module(new Uint8Array([0,97,115,109,1,0,0,0])) instanceof WebAssembly.Module])", "native-confinement-test").unwrap();
    assert_eq!(value.to_string_lossy(), "[2,true]");
    println!("native confinement: all macOS negatives and JSC/Wasm/thread positives passed");
    std::process::exit(0);
}

#[cfg(target_os = "linux")]
fn verify_nono_execute_layer(deny: bool) {
    // Test-only broad system reads let the ELF loader and shell run. Production
    // grants only urandom/own maps, never these directories.
    let caps = nono::CapabilitySet::new()
        .allow_path("/usr", nono::AccessMode::Read)
        .unwrap()
        .allow_path("/bin", nono::AccessMode::Read)
        .unwrap()
        .allow_path("/lib", nono::AccessMode::Read)
        .unwrap();
    let abi = nono::Sandbox::detect_abi().unwrap();
    let policy = nono::Sandbox::prepare_seccomp_with_abi(
        &caps,
        &abi,
        nono::sandbox::SeccompOpts::external_tcp(),
    )
    .unwrap();
    policy.apply_raw().unwrap();
    if deny {
        nono::Sandbox::restrict_execute(&[] as &[&std::path::Path]).unwrap();
    }
    let result = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 42"])
        .status();
    if deny {
        assert_eq!(
            result.unwrap_err().kind(),
            std::io::ErrorKind::PermissionDenied
        );
    } else {
        assert_eq!(result.unwrap().code(), Some(42));
    }
}
