//! Binary attachments on `sugarbun.hostCall` and `sugarbun.hostStream`,
//! driven through `WarmWorker` directly.

use std::time::Duration;

use serde_json::{Value, json};
use sugarbun::warm::{HostExecutor, HostReply, HostStream, WarmWorker, WorkerOptions};

const TIMEOUT: Duration = Duration::from_secs(20);

fn worker(source: &str) -> (tempfile::TempDir, WarmWorker) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tool.ts");
    std::fs::write(&path, source).unwrap();
    let mut w = WarmWorker::spawn(WorkerOptions {
        worker_exe: Some(env!("CARGO_BIN_EXE_sugarbun").into()),
        ..Default::default()
    })
    .unwrap();
    w.load_path(&path, &Default::default(), &[]).unwrap();
    (dir, w)
}

fn call(w: &mut WarmWorker, export: &str, host: &mut HostExecutor) -> Result<Value, String> {
    w.call(export, &json!({}), &Default::default(), TIMEOUT, Some(host))
        .map(|out| serde_json::from_str(&out.value_json).unwrap())
        .map_err(|e| e.to_string())
}

fn json_only() -> HostExecutor {
    HostExecutor::new(|_, payload, reply| reply.send(Ok(payload)))
}

/// Answers with the attachment reversed, plus its length.
fn reverser() -> HostExecutor {
    json_only().with_bytes(|_, payload, mut bytes, reply: HostReply| {
        bytes.reverse();
        reply.send_bytes(Ok((json!({"len": bytes.len(), "payload": payload}), bytes)))
    })
}

#[test]
fn typed_arrays_cross_as_bytes_in_both_directions() {
    let (_d, mut w) = worker(
        r#"
        export async function roundTrip() {
          const f = new Float32Array([1.5, -2, 3.25]);
          const { value, bytes } = await sugarbun.hostCallBytes("rev", { shape: [3] }, f);
          const back = new Uint8Array(new Uint8Array(f.buffer)).reverse();
          return { value, same: bytes.length === back.length && bytes.every((b, i) => b === back[i]) };
        }
        export async function subarray() {
          const big = new Uint8Array([9, 9, 1, 2, 3, 9]);
          const { bytes } = await sugarbun.hostCallBytes("rev", null, big.subarray(2, 5));
          return Array.from(bytes);
        }
        export async function noBytes() {
          return await sugarbun.hostCallBytes("rev", { a: 1 });
        }
        "#,
    );
    let mut host = reverser();
    assert_eq!(
        call(&mut w, "roundTrip", &mut host).unwrap(),
        json!({"value": {"len": 12, "payload": {"shape": [3]}}, "same": true})
    );
    assert_eq!(
        call(&mut w, "subarray", &mut host).unwrap(),
        json!([3, 2, 1])
    );
    // No attachment: the plain `call` path answers, with empty bytes.
    assert_eq!(
        call(&mut w, "noBytes", &mut host).unwrap(),
        json!({"value": {"a": 1}, "bytes": {}})
    );
}

#[test]
fn plain_host_call_rejects_a_bytes_answer_and_old_handlers_refuse_bytes() {
    let (_d, mut w) = worker(
        r#"
        export async function plain() {
          try { await sugarbun.hostCall("rev", null, new Uint8Array([1])); return "resolved"; }
          catch (e) { return e.message; }
        }
        "#,
    );
    let msg = call(&mut w, "plain", &mut reverser()).unwrap();
    assert!(msg.as_str().unwrap().contains("hostCallBytes"), "{msg}");
    let msg = call(&mut w, "plain", &mut json_only()).unwrap();
    assert!(
        msg.as_str().unwrap().contains("does not accept bytes"),
        "{msg}"
    );
}

#[test]
fn bytes_count_against_the_body_cap() {
    let (_d, mut w) = worker(
        r#"
        export async function big() {
          try { await sugarbun.hostCall("rev", null, new Uint8Array(2 * 1024 * 1024)); return "sent"; }
          catch (e) { return e.message; }
        }
        "#,
    );
    let msg = call(&mut w, "big", &mut reverser()).unwrap();
    assert!(msg.as_str().unwrap().contains("max-body-mb"), "{msg}");
}

/// Reads everything the guest writes, then answers with the byte count and
/// a simple checksum.
fn summer() -> HostExecutor {
    json_only().with_streams(|_, _, stream: HostStream| {
        let (mut n, mut sum) = (0u64, 0u64);
        loop {
            match stream.recv() {
                Ok(Some(chunk)) => {
                    assert!(chunk.len() <= sugarbun::protocol::STREAM_CHUNK);
                    n += chunk.len() as u64;
                    sum = chunk.iter().fold(sum, |s, &b| s.wrapping_add(b as u64));
                }
                Ok(None) => break,
                Err(e) => return stream.finish(Err(e)),
            }
        }
        stream.finish(Ok(json!({"bytes": n, "sum": sum})))
    })
}

#[test]
fn a_guest_streams_more_than_the_body_cap_to_the_host() {
    let (_d, mut w) = worker(
        r#"
        export async function upload() {
          const s = sugarbun.hostStream("sum", { kind: "test" });
          const w = s.writable.getWriter();
          let sum = 0;
          for (let i = 0; i < 48; i++) {
            const part = new Uint8Array(100_000).fill(i);
            sum += i * part.length;
            await w.write(part);
          }
          await w.write("tail");
          await w.close();
          const r = await s.result;
          return { r, sum: sum + [..."tail"].reduce((a, c) => a + c.charCodeAt(0), 0) };
        }
        "#,
    );
    let v = call(&mut w, "upload", &mut summer()).unwrap();
    assert_eq!(v["r"]["bytes"], json!(48 * 100_000 + 4));
    assert_eq!(v["r"]["sum"], v["sum"]);
}

#[test]
fn a_host_streams_to_the_guest_and_the_answer_ends_the_readable() {
    let (_d, mut w) = worker(
        r#"
        export async function download() {
          const s = sugarbun.hostStream("frames", { count: 40 });
          await s.writable.close();
          let n = 0, chunks = 0, max = 0;
          for await (const c of s.readable) { n += c.length; chunks++; max = Math.max(max, c.length); }
          return { n, chunks, max, result: await s.result };
        }
        "#,
    );
    let mut host = json_only().with_streams(|_, payload, stream: HostStream| {
        assert_eq!(stream.recv(), Ok(None));
        let count = payload["count"].as_u64().unwrap() as usize;
        for i in 0..count {
            if let Err(e) = stream.send(&vec![i as u8; 50_000]) {
                return stream.finish(Err(e));
            }
        }
        stream.finish(Ok(json!({"sent": count})))
    });
    let v = call(&mut w, "download", &mut host).unwrap();
    assert_eq!(v["n"], json!(40 * 50_000));
    assert_eq!(v["chunks"], json!(40));
    assert_eq!(v["result"], json!({"sent": 40}));
}

#[test]
fn a_slow_host_holds_back_the_guests_writes() {
    let (_d, mut w) = worker(
        r#"
        export async function flood() {
          const s = sugarbun.hostStream("slow", null);
          const w = s.writable.getWriter();
          let done = 0;
          const writes = (async () => {
            for (let i = 0; i < 12; i++) { await w.write(new Uint8Array(65536)); done++; }
            await w.close();
          })();
          await new Promise((r) => setTimeout(r, 300));
          const early = done;
          await writes;
          return { early, done, result: await s.result };
        }
        "#,
    );
    let mut host = json_only().with_streams(|_, _, stream: HostStream| {
        std::thread::sleep(Duration::from_millis(800));
        let mut chunks = 0;
        while let Ok(Some(_)) = stream.recv() {
            chunks += 1;
        }
        stream.finish(Ok(json!(chunks)))
    });
    let v = call(&mut w, "flood", &mut host).unwrap();
    let window = sugarbun::protocol::STREAM_WINDOW as u64;
    assert_eq!(v["early"], json!(window), "{v}");
    assert_eq!(v["done"], json!(12));
    assert_eq!(v["result"], json!(12));
}

#[test]
fn an_aborted_stream_errors_the_hosts_reads() {
    let (_d, mut w) = worker(
        r#"
        export async function abort() {
          const s = sugarbun.hostStream("abort", null);
          const w = s.writable.getWriter();
          await w.write(new Uint8Array([1, 2, 3]));
          await w.abort(new Error("changed my mind"));
          try { await s.result; return "resolved"; } catch (e) { return e.message; }
        }
        "#,
    );
    let mut host = json_only().with_streams(|_, _, stream: HostStream| {
        let first = stream.recv();
        let second = stream.recv();
        stream.finish(Err(format!("{first:?} then {second:?}")))
    });
    let msg = call(&mut w, "abort", &mut host).unwrap();
    assert_eq!(
        msg,
        json!("Ok(Some([1, 2, 3])) then Err(\"the guest aborted the stream\")")
    );
}

#[test]
fn hosts_without_stream_support_refuse_and_the_worker_lives_on() {
    let (_d, mut w) = worker(
        r#"
        export async function open() {
          const s = sugarbun.hostStream("nope", null);
          try { await s.result; return "resolved"; } catch (e) { return e.message; }
        }
        export function ping() { return "pong"; }
        "#,
    );
    let msg = call(&mut w, "open", &mut json_only()).unwrap();
    assert!(
        msg.as_str().unwrap().contains("does not accept streams"),
        "{msg}"
    );
    assert_eq!(
        call(&mut w, "ping", &mut json_only()).unwrap(),
        json!("pong")
    );
}

#[test]
fn streams_left_open_by_a_call_do_not_leak_into_the_next() {
    let (_d, mut w) = worker(
        r#"
        export function leave() {
          sugarbun.hostStream("hang", null);
          return "left";
        }
        export async function after() {
          const s = sugarbun.hostStream("sum", null);
          const w = s.writable.getWriter();
          await w.write(new Uint8Array([5]));
          await w.close();
          return await s.result;
        }
        "#,
    );
    let mut host = summer();
    assert_eq!(call(&mut w, "leave", &mut host).unwrap(), json!("left"));
    assert_eq!(
        call(&mut w, "after", &mut host).unwrap(),
        json!({"bytes": 1, "sum": 5})
    );
}

#[test]
fn a_call_opens_at_most_two_streams() {
    let (_d, mut w) = worker(
        r#"
        export async function three() {
          const a = sugarbun.hostStream("sum", null);
          const b = sugarbun.hostStream("sum", null);
          let third;
          try {
            sugarbun.hostStream("sum", null);
          } catch (e) {
            third = String(e.message);
          }
          for (const s of [a, b]) await s.writable.getWriter().close();
          return { third, a: await a.result, b: await b.result };
        }
        export async function afterwards() {
          // Answered streams free their places for the next ones.
          const a = sugarbun.hostStream("sum", null);
          await a.writable.getWriter().close();
          await a.result;
          const b = sugarbun.hostStream("sum", null);
          const c = sugarbun.hostStream("sum", null);
          for (const s of [b, c]) await s.writable.getWriter().close();
          return [await b.result, await c.result];
        }
        "#,
    );
    let mut host = summer();
    let out = call(&mut w, "three", &mut host).unwrap();
    assert!(
        out["third"]
            .as_str()
            .unwrap()
            .contains("at most 2 host streams"),
        "{out}"
    );
    assert_eq!(out["a"], json!({"bytes": 0, "sum": 0}));
    assert_eq!(
        call(&mut w, "afterwards", &mut host).unwrap(),
        json!([{"bytes": 0, "sum": 0}, {"bytes": 0, "sum": 0}])
    );
}

/// Cancelling the readable side aborts the stream on the host, so the
/// writable side must fail at once rather than accept writes that the host
/// will never read; aborting the writable side likewise errors the readable.
#[test]
fn cancelling_either_side_ends_both() {
    let (_d, mut w) = worker(
        r#"
        async function attempt(p) {
          const t = Date.now();
          try { await p; return `ok in ${Date.now() - t} ms`; }
          catch (e) { return e.message; }
        }
        export async function cancelThenWrite() {
          const s = sugarbun.hostStream("echo", null);
          await s.readable.cancel();
          const w = s.writable.getWriter();
          const write = await attempt(w.write(new Uint8Array(10)));
          return { write, result: await s.result };
        }
        export async function abortThenRead() {
          const s = sugarbun.hostStream("echo", null);
          await s.writable.abort(new Error("stop"));
          const r = s.readable.getReader();
          return { read: await attempt(r.read()), result: await s.result };
        }
        export async function abortWhileReading() {
          const s = sugarbun.hostStream("echo", null);
          const r = s.readable.getReader();
          const pending = attempt(r.read());
          await s.writable.abort(new Error("stop"));
          return { read: await pending };
        }
        "#,
    );
    // Waits for the guest's first chunk; answers with what it saw.
    let mut host = json_only().with_streams(|_, _, stream: HostStream| {
        let first = stream.recv();
        stream.finish(Ok(json!(format!("{first:?}"))))
    });
    let aborted = "the stream was aborted";
    let out = call(&mut w, "cancelThenWrite", &mut host).unwrap();
    let host_saw = json!("Err(\"the guest aborted the stream\")");
    assert!(out["write"].as_str().unwrap().starts_with(aborted), "{out}");
    assert_eq!(out["result"], host_saw);
    let out = call(&mut w, "abortThenRead", &mut host).unwrap();
    assert!(out["read"].as_str().unwrap().starts_with(aborted), "{out}");
    assert_eq!(out["result"], host_saw);
    let out = call(&mut w, "abortWhileReading", &mut host).unwrap();
    assert!(out["read"].as_str().unwrap().starts_with(aborted), "{out}");
}
