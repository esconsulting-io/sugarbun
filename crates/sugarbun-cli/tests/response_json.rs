mod common;
use common::*;

fn value(body: &str) -> serde_json::Value {
    let tool = Tool::new();
    tool.file("response-json.js", body);
    tool.run(&["run", "response-json.js"]).json()
}

#[test]
fn response_json_rejects_values_without_a_json_representation() {
    let result = value(
        r#"export default async () => {
  const cycle = {}; cycle.self = cycle;
  const errors = [undefined, () => 1, Symbol("x"), {toJSON() { return undefined; }}, 1n, cycle].map(value => {
    try { Response.json(value); return "accepted"; } catch (error) { return error.name; }
  });
  try { Response.json(); errors.push("accepted"); } catch (error) { errors.push(error.name); }
  return {errors, healthy: await Response.json({ok: true}).text()};
}"#,
    );
    assert_eq!(result["errors"], serde_json::json!(vec!["TypeError"; 7]));
    assert_eq!(result["healthy"], r#"{"ok":true}"#);
}

#[test]
fn response_json_preserves_standard_serialization_and_init() {
    let result = value(
        r#"export default async () => {
  const values = [null, 0, false, "", [undefined, () => 1, Symbol("x")], {skip: undefined}, NaN, "café Ω"];
  const results = [];
  for (const value of values) {
    const response = Response.json(value, {status: 201, statusText: "Created", headers: {"x-control": "kept"}});
    results.push({text: await response.text(), status: response.status, statusText: response.statusText,
      type: response.headers.get("content-type"), control: response.headers.get("x-control")});
  }
  const custom = Response.json({ok: true}, {headers: {"content-type": "application/custom+json"}});
  return {results, customType: custom.headers.get("content-type")};
}"#,
    );
    let rows = result["results"].as_array().unwrap();
    for (row, expected) in rows.iter().zip([
        "null",
        "0",
        "false",
        r#""""#,
        "[null,null,null]",
        "{}",
        "null",
        r#""café Ω""#,
    ]) {
        assert_eq!(row["text"], expected);
        assert_eq!(row["status"], 201);
        assert_eq!(row["statusText"], "Created");
        assert_eq!(row["type"], "application/json");
        assert_eq!(row["control"], "kept");
    }
    assert_eq!(rows.len(), 8);
    assert_eq!(result["customType"], "application/custom+json");
}

#[test]
fn response_json_serializes_once_before_initializing_response() {
    let result = value(
        r#"export default async () => {
  let calls = 0;
  const response = Response.json({toJSON() { calls++; return {message: "café Ω"}; }}, {status: 202});
  const text = await response.text();
  const marker = new Error("serialization marker");
  let throws = 0, sameError = false;
  try {
    Response.json({toJSON() { throws++; throw marker; }}, {status: 999, headers: {"x-control": "kept"}});
  } catch (error) { sameError = error === marker; }
  let missing = 0, missingError;
  try { Response.json({toJSON() { missing++; return undefined; }}, {status: 999}); }
  catch (error) { missingError = error.name; }
  return {calls, text, status: response.status, throws, sameError, missing, missingError};
}"#,
    );
    assert_eq!(
        result,
        serde_json::json!({"calls": 1, "text": "{\"message\":\"café Ω\"}", "status": 202,
            "throws": 1, "sameError": true, "missing": 1, "missingError": "TypeError"})
    );
}

#[test]
fn response_json_keeps_header_snapshot_and_headers_getter_error_order() {
    let result = value(
        r#"export default async () => {
  const headers = {"x-control": "before", "content-type": "application/before"};
  let calls = 0;
  const response = Response.json({toJSON() {
    calls++; headers["x-control"] = "after"; headers["content-type"] = "application/after";
    return {ok: true};
  }}, {headers});
  const marker = new Error("headers getter marker");
  let headerGets = 0, blockedCalls = 0, sameGetterError = false;
  try { Response.json({toJSON() { blockedCalls++; throw new Error("unreachable"); }}, {
    get headers() { headerGets++; throw marker; }
  }); }
  catch (error) { sameGetterError = error === marker; }
  return {calls, control: response.headers.get("x-control"), type: response.headers.get("content-type"),
    text: await response.text(), headerGets, blockedCalls, sameGetterError};
}"#,
    );
    assert_eq!(
        result,
        serde_json::json!({"calls": 1, "control": "before", "type": "application/before",
            "text": "{\"ok\":true}", "headerGets": 1, "blockedCalls": 0, "sameGetterError": true})
    );
}

#[test]
fn response_json_reads_throwing_status_getter_before_undefined_guard() {
    let result = value(
        r#"export default () => {
  return [undefined, () => 1, {toJSON() { return undefined; }}].map(data => {
    const marker = new Error("status marker");
    let calls = 0, sameError = false;
    try { Response.json(data, {get status() { calls++; throw marker; }}); }
    catch (error) { sameError = error === marker; }
    return {calls, sameError};
  });
}"#,
    );
    assert_eq!(
        result,
        serde_json::json!(vec![serde_json::json!({"calls": 1, "sameError": true}); 3])
    );
}

#[test]
fn response_json_propagates_throwing_init_coercions_on_undefined_path() {
    let result = value(
        r#"export default () => {
  const results = [];
  for (const data of [undefined, () => 1, {toJSON() { return undefined; }}]) {
    for (const kind of ["valueOf", "numberPrimitive", "toString", "stringPrimitive"]) {
      const marker = new Error("coercion marker");
      let calls = 0, sameError = false;
      const fail = () => { calls++; throw marker; };
      const init = kind === "valueOf" ? {status: {valueOf: fail}}
        : kind === "numberPrimitive" ? {status: {[Symbol.toPrimitive]: fail}}
        : kind === "toString" ? {statusText: {toString: fail}}
        : {statusText: {[Symbol.toPrimitive]: fail}};
      try { Response.json(data, init); } catch (error) { sameError = error === marker; }
      results.push({calls, sameError});
    }
  }
  return results;
}"#,
    );
    assert_eq!(
        result,
        serde_json::json!(vec![serde_json::json!({"calls": 1, "sameError": true}); 12])
    );
}

#[test]
fn response_json_coerces_once_without_changing_range_validation() {
    let result = value(
        r#"export default async () => {
  const missingLog = [];
  let missingError;
  try { Response.json(undefined, {
    status: {valueOf() { missingLog.push("status"); return 201; }},
    statusText: {toString() { missingLog.push("statusText"); return "Created"; }}
  }); } catch (error) { missingError = error.name; }
  const errors = [undefined, {ok: true}].map(data => {
    try { Response.json(data, {status: 999}); return "accepted"; }
    catch (error) { return error.name; }
  });
  const validLog = [];
  const response = Response.json({ok: true}, {
    status: {valueOf() { validLog.push("status"); return 201; }},
    statusText: {toString() { validLog.push("statusText"); return "Created"; }}
  });
  return {missingLog, missingError, errors, validLog,
    status: response.status, statusText: response.statusText, text: await response.text()};
}"#,
    );
    assert_eq!(
        result,
        serde_json::json!({"missingLog": ["status", "statusText"], "missingError": "TypeError",
            "errors": ["TypeError", "RangeError"], "validLog": ["status", "statusText"],
            "status": 201, "statusText": "Created", "text": "{\"ok\":true}"})
    );
}
