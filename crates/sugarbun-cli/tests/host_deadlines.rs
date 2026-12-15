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

/// Answers its first call, then sends large frames that no call is waiting
/// to read: they would wait in the parent's memory until the next call.
#[test]
#[ignore = "executed only as a deliberately hostile worker subprocess"]
fn fixture_park_frames() {
    use std::os::fd::FromRawFd;
    use std::os::unix::net::UnixStream;
    use sugarbun::protocol::{self, CallStatus, Init, ParentMsg, WorkerMsg};
    let mut socket = unsafe { UnixStream::from_raw_fd(protocol::WORKER_FD) };
    let read = |s: &mut UnixStream| {
        protocol::read_frame::<_, ParentMsg>(s, 64 << 20)
            .unwrap()
            .unwrap()
            .0
    };
    protocol::read_frame::<_, Init>(&mut socket, 64 << 20)
        .unwrap()
        .unwrap();
    protocol::write_frame(&mut socket, &WorkerMsg::Ready {}, &[]).unwrap();
    let ParentMsg::Load { hash, .. } = read(&mut socket) else {
        panic!("expected load")
    };
    protocol::write_frame(&mut socket, &WorkerMsg::Loaded { hash, error: None }, &[]).unwrap();
    let ParentMsg::Call { call, .. } = read(&mut socket) else {
        panic!("expected call")
    };
    let result = WorkerMsg::Result {
        call,
        status: CallStatus::Ok,
        value_len: 1,
    };
    protocol::write_frame(&mut socket, &result, b"1").unwrap();
    // Forty bodies just under the 1 MiB default body cap: fewer frames than
    // the queue holds, more bytes than its budget (sixteen full frames).
    let body = vec![b' '; (1 << 20) - 64];
    for id in 0..40 {
        let msg = WorkerMsg::HostCall {
            id,
            name: "x".into(),
            bin: body.len(),
        };
        if protocol::write_frame(&mut socket, &msg, &body).is_err() {
            return;
        }
    }
    std::thread::sleep(Duration::from_secs(60));
}

/// A warm worker whose process runs `fixture` from this test binary.
fn hostile_worker(dir: &std::path::Path, fixture: &str) -> WarmWorker {
    use std::os::unix::fs::PermissionsExt;
    let wrapper = dir.join("worker");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    let body = format!(
        "#!/bin/sh\nif [ \"$1\" = --prepare-helper ]; then exec {} \"$@\"; fi\nexec {} --ignored --exact {fixture} --nocapture\n",
        quote(env!("CARGO_BIN_EXE_sugarbun")),
        quote(std::env::current_exe().unwrap().to_str().unwrap())
    );
    std::fs::write(&wrapper, body).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("tool.ts");
    std::fs::write(&path, "export function ask() { return 1 }").unwrap();
    let mut worker = WarmWorker::spawn(WorkerOptions {
        worker_exe: Some(wrapper),
        ..Default::default()
    })
    .unwrap();
    worker.load_path(&path, &Default::default(), &[]).unwrap();
    worker
}

#[test]
fn frames_parked_between_calls_are_bounded_by_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let mut worker = hostile_worker(dir.path(), "fixture_park_frames");
    let pid = worker.pid() as libc::pid_t;
    let out = worker
        .call(
            "ask",
            &serde_json::json!({}),
            &Default::default(),
            Duration::from_secs(5),
            None,
        )
        .unwrap();
    assert_eq!(out.value_json, "1");
    // No call reads the queue now. The reader kills the worker once the
    // parked bodies pass the byte budget (about sixteen full frames), before
    // all forty 1 MiB bodies are buffered.
    // Exited, without reaping it: the worker's own waiter thread does that.
    let exited = || {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let r = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, flags) };
        r == 0 && unsafe { info.si_pid() } == pid
    };
    let start = Instant::now();
    while !exited() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the worker parked its frames and lived"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn hostile_frame_flood_and_blocked_reply_cannot_pin_the_supervisor() {
    for fixture in ["fixture_flood", "fixture_stop_reading"] {
        let dir = tempfile::tempdir().unwrap();
        let mut worker = hostile_worker(dir.path(), fixture);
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

/// A compromised worker that opens host streams during its first call, then
/// does what `scenario` names and never answers.
fn stream_fixture(scenario: &str) {
    use std::os::fd::FromRawFd;
    use std::os::unix::net::UnixStream;
    use sugarbun::protocol::{self, Init, ParentMsg, STREAM_CHUNK, STREAM_WINDOW, WorkerMsg};
    let mut s = unsafe { UnixStream::from_raw_fd(protocol::WORKER_FD) };
    let read = |s: &mut UnixStream| {
        protocol::read_frame::<_, ParentMsg>(s, 64 << 20)
            .unwrap()
            .unwrap()
            .0
    };
    protocol::read_frame::<_, Init>(&mut s, 64 << 20)
        .unwrap()
        .unwrap();
    protocol::write_frame(&mut s, &WorkerMsg::Ready {}, &[]).unwrap();
    let ParentMsg::Load { hash, .. } = read(&mut s) else {
        panic!("expected load")
    };
    protocol::write_frame(&mut s, &WorkerMsg::Loaded { hash, error: None }, &[]).unwrap();
    read(&mut s);
    // Writes after the parent killed the worker fail; that is the point.
    let send = |s: &mut UnixStream, msg: WorkerMsg, body: &[u8]| {
        let _ = protocol::write_frame(s, &msg, body);
    };
    let open = |s: &mut UnixStream, id| {
        let name = "x".to_string();
        send(s, WorkerMsg::StreamOpen { id, name }, b"{}")
    };
    let chunk = |s: &mut UnixStream, id, len| send(s, WorkerMsg::StreamChunk { id }, &vec![7; len]);
    match scenario {
        "third_stream" => (1..=3).for_each(|id| open(&mut s, id)),
        "past_credit" => {
            open(&mut s, 1);
            (0..=STREAM_WINDOW).for_each(|_| chunk(&mut s, 1, 16));
        }
        "credit_inflation" => {
            open(&mut s, 1);
            send(&mut s, WorkerMsg::StreamCredit { id: 1, n: 1 }, &[]);
        }
        "chunk_after_end" => {
            open(&mut s, 1);
            send(&mut s, WorkerMsg::StreamEnd { id: 1 }, &[]);
            chunk(&mut s, 1, 16);
        }
        "oversized_chunk" => {
            open(&mut s, 1);
            chunk(&mut s, 1, STREAM_CHUNK + 1);
        }
        "short_bytes" => {
            let msg = WorkerMsg::HostCall {
                id: 1,
                name: "x".into(),
                bin: 10,
            };
            send(&mut s, msg, b"{}");
        }
        // Everything the protocol allows at once: two streams, each a full
        // window of full chunks ahead of a host that never reads, then ended.
        "full_windows" => {
            open(&mut s, 1);
            open(&mut s, 2);
            for _ in 0..STREAM_WINDOW {
                chunk(&mut s, 1, STREAM_CHUNK);
                chunk(&mut s, 2, STREAM_CHUNK);
            }
            send(&mut s, WorkerMsg::StreamEnd { id: 1 }, &[]);
            send(&mut s, WorkerMsg::StreamEnd { id: 2 }, &[]);
        }
        _ => panic!("unknown scenario {scenario}"),
    }
    std::thread::sleep(Duration::from_secs(60));
}

macro_rules! stream_fixtures {
    ($($name:ident),*) => {$(
        #[test]
        #[ignore = "executed only as a deliberately hostile worker subprocess"]
        fn $name() {
            stream_fixture(stream_fixtures!(@strip stringify!($name)));
        }
    )*};
    (@strip $s:expr) => { $s.strip_prefix("fixture_stream_").unwrap() };
}
stream_fixtures!(
    fixture_stream_third_stream,
    fixture_stream_past_credit,
    fixture_stream_credit_inflation,
    fixture_stream_chunk_after_end,
    fixture_stream_oversized_chunk,
    fixture_stream_short_bytes,
    fixture_stream_full_windows
);

/// The parent, not the worker, enforces the stream protocol: a compromised
/// worker that breaks it is killed with the reason, and one that stays
/// inside it is left to the call's deadline like any other.
#[test]
fn hostile_stream_frames_kill_the_worker() {
    // A host that never reads, writes or answers until the call ends.
    let mut host = HostExecutor::new(|_, _, reply| drop(reply)).with_streams(|_, _, stream| {
        while !stream.is_cancelled() {
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    for (scenario, reason) in [
        ("third_stream", "host-stream admission budget exceeded"),
        ("past_credit", "it wrote past its stream credit"),
        (
            "credit_inflation",
            "it granted more stream credit than the window",
        ),
        ("chunk_after_end", "it wrote to a stream after closing it"),
        ("oversized_chunk", "over this message's cap of 65536"),
        ("short_bytes", "a host call is shorter than its bytes"),
        ("full_windows", "wall-clock limit"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut worker = hostile_worker(dir.path(), &format!("fixture_stream_{scenario}"));
        let start = Instant::now();
        let err = worker
            .call(
                "ask",
                &serde_json::json!({}),
                &Default::default(),
                Duration::from_secs(1),
                Some(&mut host),
            )
            .unwrap_err()
            .to_string();
        assert!(err.contains(reason), "{scenario}: {err}");
        assert!(!worker.alive(), "{scenario}: the worker lived");
        if scenario != "full_windows" {
            assert!(
                start.elapsed() < Duration::from_millis(900),
                "{scenario}: killed only at the deadline"
            );
        }
    }
}
