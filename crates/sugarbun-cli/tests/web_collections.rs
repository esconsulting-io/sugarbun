//! Supported web collections traverse their current pairs across mutations.

mod common;
use common::*;

fn value(body: &str) -> serde_json::Value {
    let t = Tool::new();
    t.file("collections.ts", body);
    t.run(&["run", "collections.ts"]).json()
}

#[test]
fn iterators_observe_deletion() {
    let v = value(
        r#"export default () => {
  return ["URLSearchParams", "FormData", "Headers"].map(type =>
    ["entries", "keys", "values"].map(method => {
      const p = new globalThis[type]();
      for (const [k, v] of [["a", "1"], ["b", "2"], ["c", "3"]]) p.append(k, v);
      const it = p[method]();
      const first = it.next().value;
      p.delete("b");
      return [first, ...it];
    }));
}"#,
    );
    let expected = serde_json::json!([[["a", "1"], ["c", "3"]], ["a", "c"], ["1", "3"]]);
    assert_eq!(v, serde_json::Value::Array(vec![expected; 3]));
}

#[test]
fn set_updates_values_and_removes_duplicate_pairs() {
    let v = value(
        r#"export default () => {
  return ["URLSearchParams", "FormData"].map(type => {
    const p = new globalThis[type]();
    for (const [k, v] of [["a", "1"], ["b", "2"], ["a", "3"], ["c", "4"]]) p.append(k, v);
    const it = p.entries();
    const first = it.next().value;
    p.set("a", "updated"); p.set("b", "20");
    return [first, ...it];
  });
}"#,
    );
    let expected = serde_json::json!([["a", "1"], ["b", "20"], ["c", "4"]]);
    assert_eq!(v, serde_json::Value::Array(vec![expected; 2]));
}

#[test]
fn iterator_observes_linked_url_search_replacement() {
    let v = value(
        r#"export default () => {
  const url = new URL("https://example.test/?a=1&b=2&c=3");
  const params = url.searchParams;
  const it = params.values();
  const first = it.next().value;
  url.search = "?x=10&y=20&z=30";
  return [params === url.searchParams, first, ...it];
}"#,
    );
    assert_eq!(v, serde_json::json!([true, "1", "20", "30"]));
}

#[test]
fn for_each_observes_current_pairs_and_keeps_callback_arguments() {
    let v = value(
        r#"export default () => {
  return ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type]();
    for (const [k, v] of [["a", "1"], ["b", "2"], ["c", "3"]]) p.append(k, v);
    const seen = [];
    p.forEach(function (value, key, owner) {
      seen.push([key, value, this.marker, owner === p]);
      if (key === "a") { p.delete("b"); p.append("d", "4"); }
      if (key === "c") p.set("d", "updated");
    }, {marker: "context"});
    return seen;
  });
}"#,
    );
    let expected = serde_json::json!([
        ["a", "1", "context", true],
        ["c", "3", "context", true],
        ["d", "updated", "context", true]
    ]);
    assert_eq!(v, serde_json::Value::Array(vec![expected; 3]));
}

#[test]
fn append_and_sort_preserve_the_current_cursor() {
    let v = value(
        r#"export default () => {
  const p = new URLSearchParams("b=2&a=1");
  const it = p.entries(); const first = it.next().value;
  p.append("c", "3"); p.sort();
  return [first, ...it];
}"#,
    );
    assert_eq!(v, serde_json::json!([["b", "2"], ["b", "2"], ["c", "3"]]));
}

#[test]
fn iterators_resume_after_done_when_pairs_are_appended() {
    let v = value(
        r#"export default () => {
  return ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type](); p.append("a", "1");
    const it = p.entries(); const first = it.next().value;
    const done = it.next().done;
    p.append("b", "2");
    return [first, done, it.next()];
  });
}"#,
    );
    let expected = serde_json::json!([["a", "1"], true, {"value": ["b", "2"], "done": false}]);
    assert_eq!(v, serde_json::Value::Array(vec![expected; 3]));
}

#[test]
fn independent_iterators_yield_pair_snapshots() {
    let v = value(
        r#"export default () => {
  return ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type](); p.append("a", "1"); p.append("b", "2");
    const first = p.entries(), second = p.entries();
    const oldPair = first.next().value;
    p.set("a", "updated"); const updatedPair = second.next().value;
    oldPair[0] = "local";
    p.set("a", "later"); p.append("c", "3");
    return [oldPair, updatedPair, Array.from(first), Array.from(second),
            Array.from(p), first[Symbol.iterator]() === first];
  });
}"#,
    );
    let expected = serde_json::json!([
        ["local", "1"],
        ["a", "updated"],
        [["b", "2"], ["c", "3"]],
        [["b", "2"], ["c", "3"]],
        [["a", "later"], ["b", "2"], ["c", "3"]],
        true
    ]);
    assert_eq!(v, serde_json::Value::Array(vec![expected; 3]));
}

#[test]
fn for_of_break_keeps_iterators_available() {
    let v = value(
        r#"export default () => {
  return ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type](); p.append("a", "1"); p.append("b", "2");
    const it = p.entries(); let first;
    for (const pair of it) { first = pair; break; }
    p.append("c", "3");
    return [first, Array.from(it)];
  });
}"#,
    );
    let expected = serde_json::json!([["a", "1"], [["b", "2"], ["c", "3"]]]);
    assert_eq!(v, serde_json::Value::Array(vec![expected; 3]));
}

#[test]
fn headers_insertion_uses_current_sorted_positions() {
    let v = value(
        r#"export default () => {
  return ["a", "b"].map(firstKey => {
    const h = new Headers([[firstKey, "first"], ["c", "3"]]);
    const it = h.entries(); const first = it.next().value;
    h.append(firstKey === "a" ? "b" : "a", "added");
    return [first, ...it];
  });
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            [["a", "first"], ["b", "added"], ["c", "3"]],
            [["b", "first"], ["b", "first"], ["c", "3"]]
        ])
    );
}

#[test]
fn headers_cookie_replacement_drops_old_remaining_pairs() {
    let v = value(
        r#"export default () => {
  const h = new Headers([["set-cookie", "a=1"], ["set-cookie", "b=2"], ["z", "last"]]);
  const it = h.entries(); const first = it.next().value;
  h.set("set-cookie", "c=3");
  return [first, ...it];
}"#,
    );
    assert_eq!(v, serde_json::json!([["set-cookie", "a=1"], ["z", "last"]]));
}

#[test]
fn headers_keep_combined_values_and_cookie_order() {
    let v = value(
        r#"export default () => {
  const h = new Headers([["a", "1"], ["b", "2"], ["b", "3"],
                         ["set-cookie", "a=1"], ["set-cookie", "b=2"]]);
  const it = h.entries(); const first = it.next().value;
  h.append("b", "4"); h.append("set-cookie", "c=3");
  return [[first, ...it], h.getSetCookie()];
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([
            [
                ["a", "1"],
                ["b", "2, 3, 4"],
                ["set-cookie", "a=1"],
                ["set-cookie", "b=2"],
                ["set-cookie", "c=3"]
            ],
            ["a=1", "b=2", "c=3"]
        ])
    );
}

#[test]
fn form_data_iteration_keeps_file_identity_and_metadata() {
    let v = value(
        r#"export default () => {
  const p = new FormData(); p.append("label", "old");
  p.append("file", new Blob(["contents"], {type: "text/plain"}), "x.txt");
  const file = p.get("file"), it = p.entries(); const first = it.next().value;
  p.set("label", "updated"); const pair = it.next().value;
  return [first, pair[0], pair[1] === file, pair[1].name, pair[1].size, pair[1].type];
}"#,
    );
    assert_eq!(
        v,
        serde_json::json!([["label", "old"], "file", true, "x.txt", 8, "text/plain"])
    );
}

#[test]
fn collection_iterators_keep_native_helpers_and_non_enumerable_methods() {
    let v = value(
        r#"export default () => {
  const native = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));
  const helpers = ["map", "filter", "take", "drop", "flatMap", "reduce", "forEach", "some", "every", "find", "toArray"];
  return ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type](); p.append("a", "1");
    return [p.entries(), p.keys(), p.values(), p[Symbol.iterator]()].map(it => ({
      helpers: helpers.every(name => it[name] === native[name]),
      chain: Object.prototype.isPrototypeOf.call(native, it),
      own: Object.keys(it), self: it[Symbol.iterator]() === it,
      from: typeof Iterator !== "function" || typeof Iterator.from !== "function" || Iterator.from(it) === it
    }));
  });
}"#,
    );
    let row =
        serde_json::json!({"helpers": true, "chain": true, "own": [], "self": true, "from": true});
    let collection = serde_json::Value::Array(vec![row; 4]);
    assert_eq!(v, serde_json::Value::Array(vec![collection; 3]));
}

#[test]
fn supported_native_helpers_work_on_collection_values() {
    let v = value(
        r#"export default () => {
  const native = Object.getPrototypeOf(Object.getPrototypeOf([][Symbol.iterator]()));
  const names = ["map", "filter", "take", "drop", "flatMap", "reduce", "forEach", "some", "every", "find", "toArray"];
  return ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type]();
    for (const [k, v] of [["a", "1"], ["b", "2"], ["c", "3"]]) p.append(k, v);
    const available = {}, result = {};
    for (const name of names) {
      available[name] = typeof native[name] === "function";
      if (!available[name]) { result[name] = "unavailable"; continue; }
      const it = p.values();
      switch (name) {
        case "map": result[name] = Array.from(it.map(v => Number(v) * 2)); break;
        case "filter": result[name] = Array.from(it.filter(v => v !== "2")); break;
        case "take": result[name] = Array.from(it.take(2)); break;
        case "drop": result[name] = Array.from(it.drop(1)); break;
        case "flatMap": result[name] = Array.from(it.flatMap(v => [v, v])); break;
        case "reduce": result[name] = it.reduce((sum, v) => sum + Number(v), 0); break;
        case "forEach": { const seen = []; it.forEach(v => seen.push(v)); result[name] = seen; break; }
        case "some": result[name] = it.some(v => v === "2"); break;
        case "every": result[name] = it.every(v => Number(v) > 0); break;
        case "find": result[name] = it.find(v => v === "2"); break;
        case "toArray": result[name] = it.toArray(); break;
      }
    }
    return {available, result};
  });
}"#,
    );
    let expected = serde_json::json!({
        "map": [2, 4, 6], "filter": ["1", "3"], "take": ["1", "2"],
        "drop": ["2", "3"], "flatMap": ["1", "1", "2", "2", "3", "3"],
        "reduce": 6, "forEach": ["1", "2", "3"], "some": true,
        "every": true, "find": "2", "toArray": ["1", "2", "3"]
    });
    for row in v.as_array().unwrap() {
        for (name, expected_value) in expected.as_object().unwrap() {
            if row["available"][name] == true {
                assert_eq!(&row["result"][name], expected_value, "{name}");
            } else {
                assert_eq!(row["result"][name], "unavailable");
            }
        }
    }
}

#[test]
fn native_helper_chains_observe_live_mutations() {
    let v = value(
        r#"export default () => {
  const native = [][Symbol.iterator]();
  if (!["map", "filter", "take"].every(name => typeof native[name] === "function")) return {supported: false};
  const result = ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type]();
    for (const [k, v] of [["a", "1"], ["b", "2"], ["c", "3"]]) p.append(k, v);
    const it = p.entries();
    const taken = Array.from(it.map(([k, v]) => {
      if (k === "a") { p.delete("b"); p.append("d", "4"); }
      return k + v;
    }).filter(v => v !== "c3").take(2));
    p.append("e", "5");
    return [taken, Array.from(it)];
  });
  return {supported: true, result};
}"#,
    );
    if v["supported"] == false {
        return;
    }
    let row = serde_json::json!([["a1", "d4"], [["e", "5"]]]);
    assert_eq!(v["result"], serde_json::Value::Array(vec![row; 3]));
}

#[test]
fn native_take_does_not_close_collection_cursors() {
    let v = value(
        r#"export default () => {
  if (typeof [][Symbol.iterator]().take !== "function") return {supported: false};
  const result = ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type]();
    for (const [k, v] of [["a", "1"], ["b", "2"], ["c", "3"]]) p.append(k, v);
    const it = p.values(); const taken = Array.from(it.take(1));
    p.append("d", "4");
    return [taken, Array.from(it)];
  });
  return {supported: true, result};
}"#,
    );
    if v["supported"] == false {
        return;
    }
    let row = serde_json::json!([["1"], ["2", "3", "4"]]);
    assert_eq!(v["result"], serde_json::Value::Array(vec![row; 3]));
}

#[test]
fn breaking_a_native_helper_keeps_collection_cursors() {
    let v = value(
        r#"export default () => {
  if (typeof [][Symbol.iterator]().map !== "function") return {supported: false};
  const result = ["URLSearchParams", "FormData", "Headers"].map(type => {
    const p = new globalThis[type]();
    for (const [k, v] of [["a", "1"], ["b", "2"], ["c", "3"]]) p.append(k, v);
    const it = p.values(); let first;
    for (const v of it.map(v => v + "!")) { first = v; break; }
    p.append("d", "4");
    return [first, Array.from(it)];
  });
  return {supported: true, result};
}"#,
    );
    if v["supported"] == false {
        return;
    }
    let row = serde_json::json!(["1!", ["2", "3", "4"]]);
    assert_eq!(v["result"], serde_json::Value::Array(vec![row; 3]));
}
