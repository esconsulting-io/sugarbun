//! Inherited Request bodies transfer ownership; clone still tees its body.

mod common;
use common::*;

#[test]
fn externally_locked_source_rejects_without_consuming_the_request() {
    let v = value(
        r#"export default async () => {
  const source = new ReadableStream({start(c) {c.enqueue(new TextEncoder().encode("abc")); c.close();}});
  const original = new Request("https://example.test/", {method: "POST", body: source, duplex: "half"});
  const reader = source.getReader();
  let error = null;
  try {new Request(original);} catch (e) {error = e.name;}
  const state = [error, original.bodyUsed, source.locked];
  reader.releaseLock();
  try {state.push(await new Request(original).text());} catch (e) {state.push(e.name);}
  return state;
}"#,
    );
    assert_eq!(v, serde_json::json!(["TypeError", false, true, "abc"]));
}

fn value(body: &str) -> serde_json::Value {
    let t = Tool::new();
    t.file("request.ts", body);
    t.run(&["run", "request.ts"]).json()
}

#[test]
fn inherited_buffered_bodies_lock_the_original_stream() {
    let v = value(
        r#"export default async () => {
  const inputs = ["abc", "", new Uint8Array([97, 98, 99]), new Blob(["abc"]), new URLSearchParams("a=b")];
  const out = [];
  for (const body of inputs) {
    const original = new Request("https://example.test/", {method: "POST", body});
    const old = original.body;
    const derived = new Request(original);
    const state = [original.bodyUsed, old.locked, old === derived.body, derived.bodyUsed];
    try { const reader = old.getReader(); reader.releaseLock(); state.push("readable"); } catch (e) { state.push(e.name); }
    try { await original.text(); state.push("readable"); } catch (e) { state.push(e.name); }
    try { state.push(await derived.text()); } catch (e) { state.push(e.name); }
    state.push(derived.bodyUsed);
    out.push(state);
  }
  return out;
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            [
                true,
                true,
                false,
                false,
                "TypeError",
                "TypeError",
                "abc",
                true
            ],
            [true, true, false, false, "TypeError", "TypeError", "", true],
            [
                true,
                true,
                false,
                false,
                "TypeError",
                "TypeError",
                "abc",
                true
            ],
            [
                true,
                true,
                false,
                false,
                "TypeError",
                "TypeError",
                "abc",
                true
            ],
            [
                true,
                true,
                false,
                false,
                "TypeError",
                "TypeError",
                "a=b",
                true
            ]
        ])
    );
}

#[test]
fn inherited_stream_and_chained_requests_keep_the_payload() {
    let v = value(
        r#"export default async () => {
  const source = new ReadableStream({start(c) {c.enqueue(new TextEncoder().encode("stream")); c.close();}});
  const first = new Request("https://example.test/", {method: "POST", body: source, duplex: "half"});
  const old = first.body;
  const second = new Request(first);
  const third = new Request(second);
  return [first.bodyUsed, second.bodyUsed, third.bodyUsed, old.locked, await third.text()];
}"#,
    );
    assert_eq!(v, serde_json::json!([true, true, false, true, "stream"]));
}

#[test]
fn unusable_inherited_bodies_reject_but_replacements_work() {
    let v = value(
        r#"export default async () => {
  const out = [];
  for (const kind of ["used", "locked"]) {
    const original = new Request("https://example.test/", {method: "POST", body: "old"});
    let reader;
    if (kind === "used") await original.text(); else reader = original.body.getReader();
    const errors = [];
    for (const init of [{}, {body: null}, {body: undefined}]) {
      try {new Request(original, init); errors.push("accepted");} catch (e) {errors.push(e.name);}
    }
    const replacement = new Request(original, {body: "new"});
    out.push([errors, await replacement.text()]);
    if (reader) reader.releaseLock();
  }
  return out;
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            [["TypeError", "TypeError", "TypeError"], "new"],
            [["TypeError", "TypeError", "TypeError"], "new"]
        ])
    );
}

#[test]
fn rejected_constructor_does_not_transfer_the_body() {
    let v = value(
        r#"export default async () => {
  const out = [];
  for (const init of [{method: "GET"}, {method: "HEAD"}, {signal: {}}]) {
    const original = new Request("https://example.test/", {method: "POST", body: "old"});
    const old = original.body;
    let error;
    try {new Request(original, init);} catch (e) {error = e.name;}
    out.push([error, original.bodyUsed, old.locked, await original.text()]);
  }
  return out;
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            ["TypeError", false, false, "old"],
            ["TypeError", false, false, "old"],
            ["TypeError", false, false, "old"]
        ])
    );
}

#[test]
fn null_bodies_and_explicit_replacements_do_not_transfer() {
    let v = value(
        r#"export default async () => {
  const empty = new Request("https://example.test/");
  const derived = new Request(empty);
  const original = new Request("https://example.test/", {method: "POST", body: "old"});
  const old = original.body;
  const replacement = new Request(original, {body: "new"});
  return [empty.body, derived.body, empty.bodyUsed, derived.bodyUsed,
    original.bodyUsed, old.locked, await original.text(), await replacement.text()];
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([null, null, false, false, false, false, "old", "new"])
    );
}

#[test]
fn clones_preserve_both_branches_and_metadata() {
    let v = value(
        r#"export default async () => {
  const out = [];
  for (const streaming of [false, true]) {
    const body = streaming ? new ReadableStream({start(c) {c.enqueue(new TextEncoder().encode("abc")); c.close();}}) : "abc";
    const original = new Request("https://example.test/path", {method: "POST", headers: {"x-test": "yes"}, body, duplex: "half"});
    const copy = original.clone();
    out.push([original.bodyUsed, copy.bodyUsed, copy.url, copy.method, copy.headers.get("x-test"), await original.text(), await copy.text()]);
  }
  const empty = new Request("https://example.test/");
  const emptyCopy = empty.clone();
  out.push([empty.body, emptyCopy.body, empty.bodyUsed, emptyCopy.bodyUsed]);
  return out;
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            [
                false,
                false,
                "https://example.test/path",
                "POST",
                "yes",
                "abc",
                "abc"
            ],
            [
                false,
                false,
                "https://example.test/path",
                "POST",
                "yes",
                "abc",
                "abc"
            ],
            [null, null, false, false]
        ])
    );
}

#[test]
fn transferred_stream_errors_and_cancellation_propagate() {
    let v = value(
        r#"export default async () => {
  const failed = new Request("https://example.test/", {method: "POST", duplex: "half", body: new ReadableStream({pull(c) {c.error(new Error("source failed"));}})});
  const inherited = new Request(failed);
  let error;
  try {await inherited.text();} catch (e) {error = e.message;}
  let cancelled;
  const original = new Request("https://example.test/", {method: "POST", duplex: "half", body: new ReadableStream({cancel(reason) {cancelled = reason;}})});
  const copy = new Request(original);
  await copy.body.cancel("stop");
  await new Promise(resolve => setTimeout(resolve, 0));
  return [error, failed.bodyUsed, inherited.bodyUsed, original.bodyUsed, cancelled];
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!(["source failed", true, true, true, "stop"])
    );
}
