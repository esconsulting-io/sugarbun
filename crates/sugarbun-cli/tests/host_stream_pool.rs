//! Streams a guest leaves open hold stream slots, not host-call slots.
//!
//! The executor pools are process-wide, so this saturates them in its own
//! test binary, where no other test shares them.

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
fn guests_holding_every_stream_slot_leave_host_calls_working() {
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

    // Four guests, two streams each: all eight stream slots.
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
    // Another tenant's host calls still have their own slots.
    assert_eq!(call(&mut other, "ask", &mut host_b), json!(7));
    // Its streams are refused at once instead of waiting.
    let refused = call(&mut other, "one", &mut host_b);
    assert!(
        refused
            .as_str()
            .unwrap()
            .contains("host stream capacity exhausted"),
        "{refused}"
    );

    for h in holders {
        assert_eq!(h.join().unwrap(), json!("held"));
    }
    // The holders' handlers return once their calls end, freeing the slots.
    let start = Instant::now();
    loop {
        let v = call(&mut other, "one", &mut host_b);
        if v == json!("done") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "slots not freed: {v}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
