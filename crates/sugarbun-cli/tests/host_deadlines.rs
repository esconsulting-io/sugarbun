use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use sugarbun::warm::{HostExecutor, WarmWorker, WorkerOptions};

#[test]
fn owned_blocking_host_work_outlives_timeout_without_holding_supervisor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("host.ts");
    std::fs::write(
        &path,
        "export async function ask() { return await sugarbun.hostCall('side_effect', {}) }",
    )
    .unwrap();
    let mut worker = WarmWorker::spawn(WorkerOptions {
        worker_exe: Some(env!("CARGO_BIN_EXE_sugarbun").into()),
        ..Default::default()
    })
    .unwrap();
    worker.load_path(&path, &Default::default(), &[]).unwrap();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release = Arc::new(Mutex::new(release_rx));
    let (finished_tx, finished_rx) = mpsc::channel();
    let mut host = HostExecutor::new(move |_, _, reply| {
        entered_tx.send(()).unwrap();
        release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(reply.is_cancelled());
        assert!(Instant::now() >= reply.deadline());
        reply.send(Ok(serde_json::json!("late")));
        finished_tx.send(()).unwrap();
    });
    let started = Instant::now();
    let error = worker
        .call(
            "ask",
            &serde_json::json!({}),
            &Default::default(),
            Duration::from_millis(150),
            Some(&mut host),
        )
        .unwrap_err();
    assert!(
        matches!(
            error.error,
            sugarbun::Error::Limit(sugarbun::LimitKind::Timeout)
        ),
        "{error}"
    );
    assert!(!error.worker_alive);
    assert!(started.elapsed() < Duration::from_secs(2));
    entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    release_tx.send(()).unwrap();
    finished_rx.recv_timeout(Duration::from_secs(2)).unwrap();
}

fn hostile_fixture(flood: bool) {
    use std::os::fd::FromRawFd;
    use sugarbun::protocol::{self, Init, ParentMsg, WorkerMsg};
    let mut socket = unsafe { std::os::unix::net::UnixStream::from_raw_fd(protocol::WORKER_FD) };
    protocol::read_frame::<_, Init>(&mut socket, 64 << 20)
        .unwrap()
        .unwrap();
    protocol::write_frame(&mut socket, &WorkerMsg::Ready {}, &[]).unwrap();
    let (load, _) = protocol::read_frame::<_, ParentMsg>(&mut socket, 64 << 20)
        .unwrap()
        .unwrap();
    let ParentMsg::Load { hash, .. } = load else {
        panic!("expected load")
    };
    protocol::write_frame(&mut socket, &WorkerMsg::Loaded { hash, error: None }, &[]).unwrap();
    protocol::read_frame::<_, ParentMsg>(&mut socket, 64 << 20)
        .unwrap()
        .unwrap();
    for id in 0..if flood { 100_000 } else { 1 } {
        if protocol::write_frame(
            &mut socket,
            &WorkerMsg::HostCall {
                id,
                name: "operation".into(),
                bin: 0,
            },
            b"{}",
        )
        .is_err()
        {
            return;
        }
    }
    std::thread::sleep(Duration::from_secs(60)); // deliberately never read parent responses
}

#[test]
#[ignore = "executed only as a deliberately hostile worker subprocess"]
fn fixture_flood() {
    hostile_fixture(true);
}

#[test]
#[ignore = "executed only as a deliberately hostile worker subprocess"]
fn fixture_stop_reading() {
    hostile_fixture(false);
}

#[test]
fn hostile_frame_flood_and_blocked_reply_cannot_pin_the_supervisor() {
    use std::os::unix::fs::PermissionsExt;
    for fixture in ["fixture_flood", "fixture_stop_reading"] {
        let dir = tempfile::tempdir().unwrap();
        let wrapper = dir.path().join("worker");
        let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let body = format!(
            "#!/bin/sh\nif [ \"$1\" = --prepare-helper ]; then exec {} \"$@\"; fi\nexec {} --ignored --exact {fixture} --nocapture\n",
            quote(env!("CARGO_BIN_EXE_sugarbun")),
            quote(std::env::current_exe().unwrap().to_str().unwrap())
        );
        std::fs::write(&wrapper, body).unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join("tool.ts");
        std::fs::write(&path, "export function ask() { return 1 }").unwrap();
        let mut worker = WarmWorker::spawn(WorkerOptions {
            worker_exe: Some(wrapper),
            ..Default::default()
        })
        .unwrap();
        worker.load_path(&path, &Default::default(), &[]).unwrap();
        let pid = worker.pid() as libc::pid_t;
        let mut host = |_: &str, _: serde_json::Value, reply: sugarbun::warm::HostReply| {
            reply.send(Ok(serde_json::json!("x".repeat(512 << 10))))
        };
        let start = Instant::now();
        assert!(
            worker
                .call(
                    "ask",
                    &serde_json::json!({}),
                    &Default::default(),
                    Duration::from_millis(250),
                    Some(&mut host)
                )
                .is_err()
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(!worker.alive());
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1, "hostile worker survived");
    }
}
