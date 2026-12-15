//! Streams a guest leaves open hold its own worker's stream slots: not the
//! process-wide host-call slots, and not other workers' stream slots.
//!
//! The host-call pool is process-wide, so this test runs in its own binary,
//! where no other test shares it.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sugarbun::warm::{HostExecutor, HostStream, WarmWorker, WorkerOptions};

const SOURCE: &str = r#"
export async function hold() {
  // Two open streams the guest never writes to or closes.
  sugarbun.hostStream("hold", null);
  sugarbun.hostStream("hold", null);
  await new Promise((r) => setTimeout(r, 4000));
  return "held";
}
export async function ask() {
  return await sugarbun.hostCall("echo", 7);
}
export async function linger() {
  // Opens a stream whose handler outlives this call. The handler's first
  // chunk shows it is running: a handler whose call ended before it
  // started is skipped and gives its slot back at once.
  const s = sugarbun.hostStream("linger", null);
  await s.readable.getReader().read();
  return "opened";
}
export async function one() {
  const s = sugarbun.hostStream("hold", null);
  await s.writable.getWriter().close();
  try {
    return await s.result;
  } catch (e) {
    return String(e.message);
  }
}
"#;

fn worker(dir: &std::path::Path) -> WarmWorker {
    let path = dir.join("tool.ts");
    std::fs::write(&path, SOURCE).unwrap();
    let mut w = WarmWorker::spawn(WorkerOptions {
        worker_exe: Some(env!("CARGO_BIN_EXE_sugarbun").into()),
        ..Default::default()
    })
    .unwrap();
    w.load_path(&path, &Default::default(), &[]).unwrap();
    w
}

fn call(w: &mut WarmWorker, export: &str, host: &mut HostExecutor) -> Value {
    let out = w
        .call(
            export,
            &json!({}),
            &Default::default(),
            Duration::from_secs(20),
            Some(host),
        )
        .unwrap();
    serde_json::from_str(&out.value_json).unwrap()
}

#[test]
fn guests_holding_streams_open_do_not_starve_other_workers() {
    let dir = tempfile::tempdir().unwrap();
    let entered = Arc::new(AtomicUsize::new(0));
    let counter = entered.clone();
    let host = HostExecutor::new(|_, payload, reply| reply.send(Ok(payload))).with_streams(
        move |_, _, stream: HostStream| {
            counter.fetch_add(1, Ordering::SeqCst);
            // Like a handler that reads the whole upload: it waits for as
            // long as the guest keeps the stream open.
            while let Ok(Some(_)) = stream.recv() {}
            stream.finish(Ok(json!("done")));
        },
    );

    // Four guests, two streams each: eight handlers waiting on guests. With
    // one process-wide pool of eight this refused every other stream.
    let holders: Vec<_> = (0..4)
        .map(|_| {
            let mut w = worker(dir.path());
            let mut host = host.clone();
            std::thread::spawn(move || call(&mut w, "hold", &mut host))
        })
        .collect();
    let start = Instant::now();
    while entered.load(Ordering::SeqCst) < 8 {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "streams did not open"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let mut other = worker(dir.path());
    let mut host_b = host.clone();
    // Another tenant's host calls and streams both still work.
    assert_eq!(call(&mut other, "ask", &mut host_b), json!(7));
    assert_eq!(call(&mut other, "one", &mut host_b), json!("done"));
    assert!(
        holders.iter().all(|h| !h.is_finished()),
        "the holders' streams were not open while the other worker streamed"
    );

    for h in holders {
        assert_eq!(h.join().unwrap(), json!("held"));
    }
}

/// A handler that keeps running after its call ended still holds one of
/// its worker's two slots, so that worker's streams are refused until it
/// returns, while other workers are unaffected.
#[test]
fn handlers_that_outlive_their_call_hold_only_their_workers_slots() {
    let dir = tempfile::tempdir().unwrap();
    let release = Arc::new(AtomicUsize::new(0));
    let gate = release.clone();
    let mut host = HostExecutor::new(|_, payload, reply| reply.send(Ok(payload))).with_streams(
        move |name, _, stream: HostStream| {
            if name == "linger" {
                stream.send(b"started").unwrap();
                drop(stream); // keeps working after giving up the stream
                while gate.load(Ordering::SeqCst) == 0 {
                    std::thread::sleep(Duration::from_millis(10));
                }
                return;
            }
            while let Ok(Some(_)) = stream.recv() {}
            stream.finish(Ok(json!("done")));
        },
    );
    let mut busy = worker(dir.path());
    let mut other = worker(dir.path());
    assert_eq!(call(&mut busy, "linger", &mut host), json!("opened"));
    assert_eq!(call(&mut busy, "linger", &mut host), json!("opened"));
    let refused = call(&mut busy, "one", &mut host);
    assert!(
        refused
            .as_str()
            .unwrap()
            .contains("this worker's 2 stream handlers have not returned"),
        "{refused}"
    );
    // The worker lives on and its host calls are unaffected.
    assert_eq!(call(&mut busy, "ask", &mut host), json!(7));
    assert_eq!(call(&mut other, "one", &mut host), json!("done"));

    release.store(1, Ordering::SeqCst);
    let start = Instant::now();
    loop {
        let v = call(&mut busy, "one", &mut host);
        if v == json!("done") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "slots not freed: {v}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
