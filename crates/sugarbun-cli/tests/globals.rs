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
