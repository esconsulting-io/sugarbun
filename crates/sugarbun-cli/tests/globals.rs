//! Timers, base64, structuredClone, queueMicrotask, and AbortController.

mod common;
use common::*;

fn value(body: &str) -> serde_json::Value {
    let t = Tool::new();
    t.file("g.ts", body);
    t.run(&["run", "g.ts"]).json()
}

#[test]
fn timers_order_args_and_clear() {
    let v = value(
        r#"export default () => new Promise((resolve) => {
  const log: string[] = [];
  let pending = 2;
  const done = () => { if (--pending === 0) resolve(log); };
  setTimeout((a, b) => { log.push(`t30:${a}${b}`); done(); }, 30, "x", "y");
  setTimeout(() => log.push("t0"), 0);
  setTimeout(() => log.push("t10"), 10);
  const gone = setTimeout(() => log.push("cleared"), 5);
  clearTimeout(gone);
  queueMicrotask(() => log.push("micro"));
  let n = 0;
  const iv = setInterval(() => { log.push(`i${++n}`); if (n === 3) { clearInterval(iv); done(); } }, 5);
})"#,
    );
    let log: Vec<String> = serde_json::from_value(v).unwrap();
    assert_eq!(log[0], "micro");
    assert_eq!(log[1], "t0");
    assert!(log.contains(&"t30:xy".to_string()));
    assert!(!log.contains(&"cleared".to_string()));
    assert_eq!(
        log.iter().filter(|l| l.starts_with('i')).count(),
        3,
        "{log:?}"
    );
    let pos = |s: &str| log.iter().position(|l| l == s).unwrap();
    assert!(pos("t10") < pos("t30:xy"));
}

#[test]
fn awaiting_a_timer_settles_the_result() {
    let v = value(
        "export default async () => { await new Promise(r => setTimeout(r, 20)); return 'later'; }",
    );
    assert_eq!(v, "later");
}

#[test]
fn timers_are_bounded_by_the_deadline() {
    let t = Tool::new();
    t.file(
        "late.js",
        "export default () => new Promise(r => setTimeout(() => r(1), 5000))",
    );
    let r = t.run(&["run", "late.js", "--timeout-s=0.5"]);
    r.fails_with(4, "wall-clock limit");
    assert!(r.elapsed.as_secs_f64() < 2.5, "took {:?}", r.elapsed);
    // An interval that never stops does not keep a finished run alive.
    t.file(
        "iv.js",
        "export default () => { setInterval(() => {}, 10); return 'done'; }",
    );
    assert_eq!(t.run(&["run", "iv.js"]).ok(), "\"done\"");
}

#[test]
fn a_throw_in_a_timer_fails_the_run() {
    let t = Tool::new();
    t.file("boom.js", "export default () => new Promise(() => { setTimeout(() => { throw new RangeError('in timer'); }, 5); })");
    t.run(&["run", "boom.js"])
        .fails_with(1, "RangeError: in timer");
    t.file("str.js", "export default () => setTimeout('1 + 1', 0)");
    t.run(&["run", "str.js"])
        .fails_with(1, "strings are not evaluated");
}

#[test]
fn base64() {
    let v = value(
        r#"export default () => {
  const err = (f: () => unknown) => { try { f(); return "ok"; } catch (e) { return e.name + (e instanceof DOMException ? "/dom" : ""); } };
  return {
    btoa: btoa("hello\u00ff"),
    atob: atob("aGVsbG//"),
    spaces: atob(" aGVs\nbG8= "),
    nopad: atob("aGVsbG8"),
    round: atob(btoa(String.fromCharCode(...Array.from({ length: 256 }, (_, i) => i)))).length,
    wide: err(() => btoa("€")),
    junk: err(() => atob("@@@")),
    badLen: err(() => atob("abcde")),
  };
}"#,
    );
    assert_eq!(v["btoa"], "aGVsbG//");
    assert_eq!(v["btoa"].as_str().unwrap().len(), 8);
    assert_eq!(v["atob"], "hello\u{ff}");
    assert_eq!(v["spaces"], "hello");
    assert_eq!(v["nopad"], "hello");
    assert_eq!(v["round"], 256);
    assert_eq!(v["wide"], "InvalidCharacterError/dom");
    assert_eq!(v["junk"], "InvalidCharacterError/dom");
    assert_eq!(v["badLen"], "InvalidCharacterError/dom");
}

#[test]
fn structured_clone() {
    let v = value(
        r#"export default () => {
  const a: any = { n: 1, d: new Date(0), m: new Map([[1, { x: 2 }]]), s: new Set([1, 2]), u: new Uint8Array([1, 2, 3]), r: /x/gi, e: new TypeError("t"), nested: { arr: [1, [2]] } };
  a.self = a;
  const b = structuredClone(a);
  const err = (v: unknown) => { try { structuredClone(v); return "ok"; } catch (e) { return e.name + (e instanceof DOMException ? "/dom" : ""); } };
  return {
    distinct: b !== a && b.nested !== a.nested && b.m !== a.m,
    cycle: b.self === b,
    date: b.d instanceof Date && b.d.getTime() === 0,
    map: b.m.get(1).x,
    set: [...b.s],
    bytes: Array.from(b.u),
    bytesCopied: b.u.buffer !== a.u.buffer,
    regex: b.r.flags,
    error: b.e instanceof TypeError && b.e.message,
    fn: err(() => 1),
    sym: err(Symbol("s")),
    headers: err(new Headers()),
    prim: structuredClone("s"),
  };
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!({
            "distinct": true, "cycle": true, "date": true, "map": 2, "set": [1, 2], "bytes": [1, 2, 3],
            "bytesCopied": true, "regex": "gi", "error": "t", "fn": "DataCloneError/dom",
            "sym": "DataCloneError/dom", "headers": "DataCloneError/dom", "prim": "s"
        })
    );
}

#[test]
fn abort_controller_and_signal() {
    let v = value(
        r#"export default async () => {
  const c = new AbortController();
  const events: string[] = [];
  c.signal.onabort = () => events.push("onabort");
  c.signal.addEventListener("abort", (e: any) => events.push("listener:" + e.type));
  const before = c.signal.aborted;
  c.abort();
  c.abort();
  let thrown = "";
  try { c.signal.throwIfAborted(); } catch (e) { thrown = e.name; }
  const custom = new AbortController();
  custom.abort(42);
  const any = AbortSignal.any([new AbortController().signal, AbortSignal.abort("first")]);
  const t = AbortSignal.timeout(10);
  await new Promise(r => setTimeout(r, 40));
  let ctor = "";
  try { new (AbortSignal as any)(); } catch (e) { ctor = e.name; }
  return { before, after: c.signal.aborted, events, thrown, reason: c.signal.reason.name, custom: custom.signal.reason, any: any.reason, timeout: t.reason.name, ctor };
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!({
            "before": false, "after": true, "events": ["onabort", "listener:abort"], "thrown": "AbortError",
            "reason": "AbortError", "custom": 42, "any": "first", "timeout": "TimeoutError", "ctor": "TypeError"
        })
    );
}

#[test]
fn web_streams_are_globals() {
    let v = value(
        r#"export default async () => {
  const names = ["ReadableStream", "WritableStream", "TransformStream", "TextEncoderStream", "TextDecoderStream",
    "ReadableStreamDefaultReader", "WritableStreamDefaultWriter", "ByteLengthQueuingStrategy", "CountQueuingStrategy"];
  const types = names.map((n) => typeof (globalThis as any)[n]);
  const upper = new TransformStream<string, string>({ transform(c, ctl) { ctl.enqueue(c.toUpperCase()); } });
  const seen: string[] = [];
  const sink = new WritableStream<string>({ write(c) { seen.push(c); } });
  const src = new ReadableStream<string>({ start(c) { c.enqueue("a"); c.enqueue("b"); c.close(); } });
  await src.pipeThrough(upper).pipeTo(sink);
  const [l, r] = new ReadableStream({ start(c) { c.enqueue(1); c.close(); } }).tee();
  const tee = [(await l.getReader().read()).value, (await r.getReader().read()).value];
  // A multi-byte character split across chunks decodes whole.
  const bytes = new TextEncoder().encode("é😀");
  const split = new ReadableStream({ start(c) { for (const b of bytes) c.enqueue(new Uint8Array([b])); c.close(); } });
  let text = "";
  for await (const s of split.pipeThrough(new TextDecoderStream())) text += s;
  const enc: number[] = [];
  for await (const u of new ReadableStream({ start(c) { c.enqueue("\ud83d"); c.enqueue("\ude00"); c.close(); } }).pipeThrough(new TextEncoderStream())) enc.push(...u);
  const d = new TextDecoder();
  const streamed = d.decode(new Uint8Array([0xe2, 0x82]), { stream: true }) + d.decode(new Uint8Array([0xac]));
  let cloneErr = "";
  try { structuredClone(new ReadableStream()); } catch (e) { cloneErr = e.name; }
  return { types, seen, tee, text, enc, streamed, cloneErr };
}"#,
    );
    assert!(
        v["types"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t == "function"),
        "{v}"
    );
    assert_eq!(v["seen"], serde_json::json!(["A", "B"]));
    assert_eq!(v["tee"], serde_json::json!([1, 1]));
    assert_eq!(v["text"], "é😀");
    assert_eq!(v["enc"], serde_json::json!([240, 159, 152, 128]));
    assert_eq!(v["streamed"], "€");
    assert_eq!(v["cloneErr"], "DataCloneError");
}

#[test]
fn guest_responses_and_requests_have_stream_bodies() {
    let v = value(
        r#"export default async () => {
  const r = new Response("hi");
  const body = r.body!;
  const same = r.body === body;
  const reader = body.getReader();
  let locked = "";
  try { await r.text(); } catch (e) { locked = e.message; }
  const first = await reader.read();
  const end = await reader.read();
  const src = new ReadableStream({ start(c) { c.enqueue(new TextEncoder().encode("from ")); c.enqueue(new TextEncoder().encode("a stream")); c.close(); } });
  const sr = new Response(src);
  const copy = sr.clone();
  const both = [await sr.text(), await copy.text()];
  const req = new Request("https://example.com/", { method: "POST", body: JSON.stringify({ a: 1 }) });
  const reqBody = req.body instanceof ReadableStream;
  const reqJson = await req.json();
  let reqAgain = "";
  try { await req.json(); } catch (e) { reqAgain = e.name; }
  return {
    nullBody: new Response(null).body, getBody: new Request("https://example.com/").body,
    same, locked, first: Array.from(first.value!), done: end.done, used: r.bodyUsed, both, reqBody, reqJson, reqAgain,
    blob: await (await new Response("xyz", { headers: { "content-type": "text/x" } }).blob()).type,
    noBodyFor204: (() => { try { new Response("x", { status: 204 }); return "allowed"; } catch (e) { return e.name; } })(),
  };
}"#,
    );
    assert_eq!(v["nullBody"], serde_json::Value::Null);
    assert_eq!(v["getBody"], serde_json::Value::Null);
    assert_eq!(v["same"], true);
    assert!(v["locked"].as_str().unwrap().contains("locked"), "{v}");
    assert_eq!(v["first"], serde_json::json!([104, 105]));
    assert_eq!(v["done"], true);
    assert_eq!(v["used"], true);
    assert_eq!(
        v["both"],
        serde_json::json!(["from a stream", "from a stream"])
    );
    assert_eq!(v["reqBody"], true);
    assert_eq!(v["reqJson"], serde_json::json!({ "a": 1 }));
    assert_eq!(v["reqAgain"], "TypeError");
    assert_eq!(v["blob"], "text/x");
    assert_eq!(v["noBodyFor204"], "TypeError");
}

#[test]
fn blob_file_and_form_data() {
    let v = value(
        r#"export default async () => {
  const b = new Blob(["ab", new Uint8Array([99]), new Blob(["d"])], { type: "Text/Plain" });
  const f = new File([b], "x.txt", { type: "text/plain", lastModified: 5 });
  const fd = new FormData();
  fd.append("a", "1");
  fd.append("a", "2");
  fd.set("b", b);
  fd.append("c", f, "renamed.txt");
  const parsed = await new Response(fd).formData();
  const url = await new Response(new URLSearchParams("x=1&y=two")).formData();
  return {
    size: b.size, type: b.type, text: await b.text(), slice: await b.slice(1, -1).text(),
    bytes: Array.from(new Uint8Array(await b.arrayBuffer())), streamed: (await new Response(b.stream()).text()),
    file: [f.name, f.size, f.lastModified, f instanceof Blob, Object.prototype.toString.call(f)],
    all: fd.getAll("a"), bName: (fd.get("b") as File).name, cName: (fd.get("c") as File).name,
    keys: [...fd.keys()],
    parsed: [parsed.getAll("a"), (parsed.get("b") as File).name, await (parsed.get("c") as File).text(), (parsed.get("c") as File).type],
    url: [url.get("x"), url.get("y")],
    clone: await structuredClone(f).text(),
  };
}"#,
    );
    assert_eq!(v["size"], 4);
    assert_eq!(v["type"], "text/plain");
    assert_eq!(v["text"], "abcd");
    assert_eq!(v["slice"], "bc");
    assert_eq!(v["bytes"], serde_json::json!([97, 98, 99, 100]));
    assert_eq!(v["streamed"], "abcd");
    assert_eq!(
        v["file"],
        serde_json::json!(["x.txt", 4, 5, true, "[object File]"])
    );
    assert_eq!(v["all"], serde_json::json!(["1", "2"]));
    assert_eq!(v["bName"], "blob");
    assert_eq!(v["cName"], "renamed.txt");
    assert_eq!(v["keys"], serde_json::json!(["a", "a", "b", "c"]));
    assert_eq!(
        v["parsed"],
        serde_json::json!([["1", "2"], "blob", "abcd", "text/plain"])
    );
    assert_eq!(v["url"], serde_json::json!(["1", "two"]));
    assert_eq!(v["clone"], "abcd");
}
