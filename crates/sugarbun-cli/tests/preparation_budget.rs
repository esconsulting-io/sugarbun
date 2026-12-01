//! Adversarial ingestion stays inside bounded, disposable preparation helpers.
use std::path::Path;
use std::time::{Duration, Instant};
use sugarbun::{BundleOptions, Grants};

// These independent cases share the host's intentional two-helper admission
// budget. Serialize fixtures, not the production implementation or whole suite.
static PREPARATION_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn prepare<T>(f: impl FnOnce() -> T) -> T {
    sugarbun::prepare::with_executable(Some(Path::new(env!("CARGO_BIN_EXE_sugarbun"))), f)
}

#[test]
fn filenames_are_validated_before_any_host_write() {
    let _fixture = PREPARATION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let sentinel = dir.path().join("sentinel.ts");
    std::fs::write(&sentinel, "unchanged").unwrap();
    for name in [
        sentinel.to_str().unwrap(),
        "../sentinel.ts",
        "nested/file.ts",
        "",
        "package.json",
        "..",
        ".hidden.ts",
    ] {
        let result = prepare(|| {
            sugarbun::bundle_source("overwritten", name, &BundleOptions::default(), &mut |_| {})
        });
        assert!(result.is_err(), "accepted {name:?}");
        assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "unchanged");
    }
    assert!(!dir.path().join("nested").exists());
}

#[test]
fn source_artifact_modules_and_deep_parser_input_are_bounded() {
    let _fixture = PREPARATION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    // Reject oversized metadata before trying to spawn any helper or read a file.
    let huge_path = "x".repeat(4097);
    let huge_modules = vec![String::new(); 1025];
    for result in [
        sugarbun::toolkit::inspect_path(Path::new("missing.ts"), &huge_modules).map(|_| ()),
        sugarbun::toolkit::inspect_path(Path::new("missing.ts"), &["m".repeat(4097)]).map(|_| ()),
        sugarbun::toolkit::inspect_path(Path::new(&huge_path), &[]).map(|_| ()),
        sugarbun::artifact::read_sugar(Path::new(&huge_path)).map(|_| ()),
        sugarbun::prepare::prepare_source(Path::new(&huge_path), &mut |_| {}).map(|_| ()),
    ] {
        assert!(result.unwrap_err().to_string().contains("budget"));
    }
    for (name, cap) in [
        ("huge.ts", sugarbun::prepare::budget::MAX_SOURCE_BYTES),
        ("huge.sugar", sugarbun::prepare::budget::MAX_ARTIFACT_BYTES),
    ] {
        let path = dir.path().join(name);
        std::fs::File::create(&path)
            .unwrap()
            .set_len(cap as u64 + 1)
            .unwrap();
        let started = Instant::now();
        let err = prepare(|| sugarbun::check(&path, &mut |_| {})).unwrap_err();
        assert!(err.to_string().contains("budget"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(35));
    }
    let options = BundleOptions {
        toolkit: false,
        modules: (0..1025)
            .map(|i| (format!("m{i}"), String::new()))
            .collect(),
    };
    assert!(
        prepare(|| sugarbun::bundle_source("export default 1", "tool.ts", &options, &mut |_| {}))
            .is_err()
    );
    let source = format!(
        "export default {}1{}",
        "(".repeat(100_000),
        ")".repeat(100_000)
    );
    let started = Instant::now();
    assert!(
        prepare(|| sugarbun::bundle_source(
            &source,
            "tool.ts",
            &BundleOptions::default(),
            &mut |_| {}
        ))
        .is_err()
    );
    assert!(started.elapsed() < Duration::from_secs(35));
    // The embedding process remains usable after the parser's failure.
    assert!(
        prepare(|| sugarbun::bundle_source(
            "export default () => 42",
            "tool.ts",
            &BundleOptions::default(),
            &mut |_| {}
        ))
        .is_ok()
    );
}

#[test]
fn explicit_worker_executable_also_drives_warm_preparation() {
    let _fixture = PREPARATION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tool.ts");
    std::fs::write(&path, "export function answer() { return 42 }").unwrap();
    let mut worker = sugarbun::warm::WarmWorker::spawn(sugarbun::warm::WorkerOptions {
        worker_exe: Some(env!("CARGO_BIN_EXE_sugarbun").into()),
        ..Default::default()
    })
    .unwrap();
    worker.load_path(&path, &Grants::default(), &[]).unwrap();
    let out = worker
        .call(
            "answer",
            &serde_json::json!({}),
            &Default::default(),
            Duration::from_secs(1),
            None,
        )
        .unwrap();
    assert_eq!(out.value_json, "42");
}

#[test]
fn source_name_and_temp_files_survive_only_for_the_helper_lifetime() {
    let _fixture = PREPARATION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let result = prepare(|| {
        sugarbun::bundle_source(
            "export default () => 7",
            "tool.ts",
            &BundleOptions::default(),
            &mut |_| {},
        )
    })
    .unwrap();
    assert!(result.code.contains('7'));
}

#[test]
fn parent_lifetime_channel_cancels_helper_and_removes_private_source() {
    let _fixture = PREPARATION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let tmp = tempfile::tempdir().unwrap();
    let scratch = tmp
        .path()
        .canonicalize()
        .unwrap()
        .join("sugarbun-src-cancellation-test");
    std::fs::create_dir(&scratch).unwrap();
    std::fs::write(scratch.join("tool.ts"), "export default () => 1").unwrap();
    let (lifetime, child_lifetime) = std::os::unix::net::UnixStream::pair().unwrap();
    let fd = child_lifetime.as_raw_fd();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sugarbun"));
    cmd.arg("--prepare-helper")
        .arg(&scratch)
        .env("TMPDIR", tmp.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(move || {
            if fd == 4 {
                libc::fcntl(fd, libc::F_SETFD, 0);
            } else if libc::dup2(fd, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();
    drop(child_lifetime);
    // Keep stdin open: the preparation main thread is blocked receiving its
    // input. Closing the parent channel must terminate it independently.
    std::thread::sleep(Duration::from_millis(100));
    drop(lifetime);
    let started = Instant::now();
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if started.elapsed() > Duration::from_secs(3) {
            let _ = child.kill();
            panic!("orphaned preparation helper");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!scratch.exists());
}

#[test]
fn preparation_watchdog_kills_memory_and_deadline_faults() {
    let _fixture = PREPARATION_TEST.lock().unwrap_or_else(|e| e.into_inner());
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    let python = Command::new("python3")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    assert!(python.status.success());
    let python = String::from_utf8(python.stdout).unwrap();
    for (body, reason) in [
        (
            "blocks=[]\nwhile True:\n blocks.append(bytearray(16 << 20))\n time.sleep(0.01)\n",
            "memory budget",
        ),
        ("time.sleep(60)\n", "30s deadline"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("fault-helper");
        let pid_file = dir.path().join("pid");
        let path = serde_json::to_string(pid_file.to_str().unwrap()).unwrap();
        let code = format!(
            "#!{}\nimport os,time\nopen({},'w').write(str(os.getpid()))\n{}",
            python.trim(),
            path,
            body
        );
        std::fs::write(&helper, code).unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let started = Instant::now();
        let err = sugarbun::prepare::with_executable(Some(&helper), || {
            sugarbun::prepare::check_script("1", None, &mut |_| {})
        })
        .unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
        assert!(started.elapsed() < Duration::from_secs(35));
        let pid: libc::pid_t = std::fs::read_to_string(pid_file).unwrap().parse().unwrap();
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "preparation helper survived budget failure"
        );
    }
}
