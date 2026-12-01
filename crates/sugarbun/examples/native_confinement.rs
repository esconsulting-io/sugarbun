//! Native boundary regression. Run only in a disposable Linux process:
//! cargo run -p sugarbun --example native_confinement
//! Unlike JS permission tests these call the kernel directly after confinement.
#[cfg(target_os = "linux")]
fn main() {
    use std::io::Write;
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
        denied(libc::syscall(
            libc::SYS_execve,
            c"/bin/true".as_ptr(),
            std::ptr::null::<u8>(),
            std::ptr::null::<u8>(),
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
            c"/bin/true".as_ptr(),
            0,
            0,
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
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("native confinement verification requires Linux");
    std::process::exit(77);
}
