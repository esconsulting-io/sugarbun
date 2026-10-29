use serde_json::json;

use super::*;

fn inspect(src: &str) -> Inspection {
    inspect_source(src, "toolkit.ts")
}

fn one(src: &str) -> ToolPreview {
    let i = inspect(src);
    assert!(!i.has_errors(), "{:#?}", i.diagnostics);
    assert_eq!(i.tools.len(), 1, "{:#?}", i.tools);
    i.tools.into_iter().next().unwrap()
}

fn errors(src: &str) -> Vec<String> {
    inspect(src)
        .diagnostics
        .into_iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.message)
        .collect()
}

fn has_error(src: &str, needle: &str) {
    let e = errors(src);
    assert!(
        e.iter().any(|m| m.contains(needle)),
        "expected an error with {needle:?}, got {e:#?}"
    );
}

fn tags(t: &ToolPreview) -> Vec<(String, String)> {
    t.jsdoc_tags
        .iter()
        .map(|t| (t.name.clone(), t.text.clone()))
        .collect()
}

#[test]
fn exported_functions_are_tools() {
    let i = inspect(
        "export function a() { return 1 }\nexport async function b() {}\nfunction hidden() {}\n",
    );
    assert!(!i.has_errors(), "{:#?}", i.diagnostics);
    let names: Vec<_> = i.tools.iter().map(|t| t.export_name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(i.tools[1].line, 2);
}

#[test]
fn export_list_of_local_functions() {
    let i = inspect(
        "/** Adds. */\nfunction add(a: number, b: number) { return a + b }\nfunction x() {}\nexport { add as plus, x };\n",
    );
    assert!(!i.has_errors(), "{:#?}", i.diagnostics);
    assert_eq!(i.tools[0].export_name, "plus");
    assert_eq!(i.tools[0].name, "plus");
    assert_eq!(i.tools[0].description, "Adds.");
    assert_eq!(i.tools[0].param_names, ["a", "b"]);
    assert_eq!(i.tools[1].export_name, "x");
}

#[test]
fn const_arrow_and_function_expressions_are_tools() {
    let i = inspect(
        "/**\n * Adds.\n * @param a First\n * @tags math\n */\nexport const add = (a: number, b = 2) => a + b;\n\
         /** @name sub_numbers */\nexport const sub = async function (a: number, b?: number) { return a - (b ?? 0); };\n\
         export const noDoc = (x: string[]) => x;\n\
         export const notAFunction = 1, alsoAdd = (q: boolean) => q;\n\
         export let mutable = () => 1;\n\
         export var legacy = function () {};\n",
    );
    assert!(i.diagnostics.is_empty(), "{:#?}", i.diagnostics);
    let names: Vec<_> = i.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["add", "sub_numbers", "noDoc", "alsoAdd"]);
    let add = &i.tools[0];
    assert_eq!(add.description, "Adds.");
    assert_eq!(add.param_names, ["a", "b"]);
    assert_eq!(add.args_schema["required"], json!(["a"]));
    assert_eq!(
        add.args_schema["properties"]["a"],
        json!({"type": "number", "description": "First"})
    );
    assert_eq!(add.line, 6);
    assert_eq!(i.tools[1].export_name, "sub");
    assert_eq!(i.tools[2].description, "noDoc");
    assert_eq!(i.tools[3].param_names, ["q"]);
}

#[test]
fn const_function_rules_match_declarations() {
    has_error(
        "export const f = ({ a }: { a: string }) => a;",
        "destructured",
    );
    has_error(
        "export const f = (...xs: string[]) => xs;",
        "rest parameter",
    );
    has_error(
        "/** @name same */\nexport function a() {}\n/** @name same */\nexport const b = () => 1;",
        "Duplicate tool name 'same' in module",
    );
    // A JSDoc block attaches to the const statement, not to a declarator in it.
    let t = one("export const /** Not attached. */ get_x = () => 1;");
    assert_eq!(t.description, "get x");
}

#[test]
fn export_list_of_local_const_functions() {
    let i =
        inspect("/** Local. */\nconst local = (n: number) => n;\nexport { local as renamed };\n");
    assert!(!i.has_errors(), "{:#?}", i.diagnostics);
    assert_eq!(i.tools[0].export_name, "renamed");
    assert_eq!(i.tools[0].description, "Local.");
}

#[test]
fn zero_tools_is_an_error() {
    for src in ["", "const x = 1;", "export const y = 2;"] {
        let i = inspect(src);
        assert_eq!(
            i.diagnostics.last().map(|d| d.message.as_str()),
            Some("No exported functions found in source"),
            "{src:?}"
        );
    }
}

#[test]
fn export_default_overloads_and_declare_are_rejected() {
    for src in [
        "export default function () {}",
        "export default function named() {}",
        "export default () => 1;",
        "function f() {}\nexport { f as default };",
    ] {
        has_error(
            &format!("export function ok() {{}}\n{src}"),
            "export default is not supported in a toolkit",
        );
    }
    let i = inspect(
        "export function f(a: string): string;\nexport function f(a: number): string;\nexport function f(a: any) { return String(a) }\nexport function g() {}",
    );
    let overload: Vec<_> = i
        .diagnostics
        .iter()
        .filter(|d| d.message.contains("is overloaded"))
        .collect();
    assert_eq!(overload.len(), 1, "{:#?}", i.diagnostics);
    assert_eq!(overload[0].line, 1);
    assert_eq!(
        i.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["g"]
    );
    has_error(
        "export declare function f(a: string): string;",
        "export declare function f has no implementation",
    );
}

#[test]
fn name_tag() {
    assert_eq!(
        one("/** @name lookup_city */\nexport function f() {}").name,
        "lookup_city"
    );
    // An empty @name falls back to the export name, as in AgentFlow.
    let t = one("/** @name */\nexport function get_weather() {}");
    assert_eq!(t.name, "get_weather");
    assert_eq!(tags(&t), [("name".into(), "".into())]);
}

#[test]
fn tool_names_are_validated() {
    has_error(
        "/** @name 9lives */\nexport function f() {}",
        "Invalid tool name '9lives' for export 'f'",
    );
    has_error(
        "/** @name has-dash */\nexport function f() {}",
        "Invalid tool name 'has-dash' for export 'f'",
    );
    let long = "a".repeat(129);
    has_error(
        &format!("/** @name {long} */\nexport function f() {{}}"),
        "Invalid tool name",
    );
    let ok = "a".repeat(128);
    assert_eq!(
        one(&format!("/** @name {ok} */\nexport function f() {{}}")).name,
        ok
    );
}

#[test]
fn duplicate_names_rejected() {
    has_error(
        "/** @name b */\nexport function a() {}\nexport function b() {}",
        "Duplicate tool name 'b' in module",
    );
}

#[test]
fn description_precedence_and_line_breaks() {
    let t = one(
        "/**\n * Body text.\n * More.\n * @description From the tag\n *   on two lines\n */\nexport function f() {}",
    );
    assert_eq!(t.description, "From the tag\non two lines");
    let t = one("/**\n * Body text.\n * More.\n */\nexport function f() {}");
    assert_eq!(t.description, "Body text.\nMore.");
    assert_eq!(
        one("export function get_the_weather() {}").description,
        "get the weather"
    );
    assert_eq!(
        one("/* not jsdoc */\nexport function get_x() {}").description,
        "get x"
    );
    assert_eq!(
        one("/** Stray. */\nconst k = 1;\nexport function get_x() {}").description,
        "get x"
    );
}

#[test]
fn jsdoc_attaches_across_plain_comments() {
    let t = one(
        "/** The doc. */\n// a line comment\n/* a block comment */\n\n// another\nexport function f() {}",
    );
    assert_eq!(t.description, "The doc.");
    let t = one("/** First. */\n/** Second. */\nexport function f() {}");
    assert_eq!(t.description, "Second.");
}

#[test]
fn tags_are_reported_raw() {
    let t = one(
        "/**\n * Thing.\n * @tags weather, forecast\n * @allowNet {string[]} [\"api.example.com\"]\n * @requireApproval\n * @integrationDependencies.github runtime_only\n * @sourceType system\n * @group Weather\n * @param x The x\n *   on two lines\n */\nexport function f(x: string) {}",
    );
    assert_eq!(
        tags(&t),
        [
            ("tags".into(), "weather, forecast".into()),
            ("allowNet".into(), "{string[]} [\"api.example.com\"]".into()),
            ("requireApproval".into(), "".into()),
            (
                "integrationDependencies.github".into(),
                "runtime_only".into()
            ),
            ("sourceType".into(), "system".into()),
            ("group".into(), "Weather".into()),
            ("param".into(), "x The x\non two lines".into()),
        ]
    );
    assert_eq!(
        t.args_schema["properties"]["x"]["description"],
        "The x\non two lines"
    );
    let v = serde_json::to_value(&t).unwrap();
    for gone in [
        "network_allowlist",
        "require_approval",
        "integration_dependencies",
        "category",
        "tags",
    ] {
        assert!(v.get(gone).is_none(), "{gone}");
    }
}

#[test]
fn param_types_to_schema() {
    let t = one(
        "export function f(s: string, n: number, b: boolean, i: integer, a: any, u: unknown, v: void, \
         arr: string[], nested: number[][], obj: { city: string; days?: number }, \
         rec: Record<string, number>, rec2: Record<'a' | 'b', boolean>, idx: { [k: string]: number }, \
         both: { a: string; [k: string]: string }, opt: { a?: string }, untyped, un: string | number, \
         named: Options, lit: 'a', paren: (number), gen: Array<boolean>) {}",
    );
    let p = &t.args_schema["properties"];
    assert_eq!(p["s"], json!({"type": "string"}));
    assert_eq!(p["n"], json!({"type": "number"}));
    assert_eq!(p["b"], json!({"type": "boolean"}));
    assert_eq!(p["i"], json!({"type": "integer"}));
    for k in ["a", "u", "v"] {
        assert_eq!(p[k], json!({}), "{k}");
    }
    assert_eq!(
        p["arr"],
        json!({"type": "array", "items": {"type": "string"}})
    );
    assert_eq!(
        p["nested"],
        json!({"type": "array", "items": {"type": "array", "items": {"type": "number"}}})
    );
    assert_eq!(
        p["obj"],
        json!({"type": "object", "properties": {"city": {"type": "string"}, "days": {"type": "number"}}, "required": ["city"]})
    );
    assert_eq!(
        p["rec"],
        json!({"type": "object", "additionalProperties": {"type": "number"}})
    );
    assert_eq!(
        p["rec2"],
        json!({"type": "object", "additionalProperties": {"type": "boolean"}})
    );
    assert_eq!(
        p["idx"],
        json!({"type": "object", "additionalProperties": {"type": "number"}})
    );
    assert_eq!(
        p["both"],
        json!({"type": "object", "properties": {"a": {"type": "string"}}, "required": ["a"], "additionalProperties": {"type": "string"}})
    );
    assert_eq!(
        p["opt"],
        json!({"type": "object", "properties": {"a": {"type": "string"}}})
    );
    for k in ["untyped", "un", "named", "lit"] {
        assert_eq!(p[k], json!({"type": "string"}), "{k}");
    }
    assert_eq!(p["paren"], json!({"type": "number"}));
    assert_eq!(
        p["gen"],
        json!({"type": "array", "items": {"type": "boolean"}})
    );
}

#[test]
fn untyped_literal_defaults_infer_types() {
    let t = one(
        "export function f(b = 3, neg = -1.5, d = [1], e = [], s = 'x', tpl = `y`, t = true, nul = null, o = {}, typed: string = 'z') {}",
    );
    let p = &t.args_schema["properties"];
    assert_eq!(p["b"], json!({"type": "number"}));
    assert_eq!(p["neg"], json!({"type": "number"}));
    assert_eq!(
        p["d"],
        json!({"type": "array", "items": {"type": "number"}})
    );
    assert_eq!(p["e"], json!({"type": "array"}));
    assert_eq!(p["s"], json!({"type": "string"}));
    assert_eq!(p["tpl"], json!({"type": "string"}));
    assert_eq!(p["t"], json!({"type": "boolean"}));
    assert_eq!(p["nul"], json!({"type": "string"}));
    assert_eq!(p["o"], json!({"type": "string"}));
    assert_eq!(p["typed"], json!({"type": "string"}));
    let js = inspect_source("export function f(n = 3, xs = ['a']) {}", "t.js");
    assert_eq!(
        js.tools[0].args_schema["properties"]["n"],
        json!({"type": "number"})
    );
    assert_eq!(
        js.tools[0].args_schema["properties"]["xs"],
        json!({"type": "array", "items": {"type": "string"}})
    );
}

#[test]
fn required_omitted_when_empty_and_order_kept() {
    let t = one("export function f(zeta: string, alpha?: number, mid = 3) {}");
    assert_eq!(t.param_names, ["zeta", "alpha", "mid"]);
    assert_eq!(t.args_schema["required"], json!(["zeta"]));
    let t = one("export function f(a?: string, b = 1) {}");
    assert!(t.args_schema.get("required").is_none(), "{}", t.args_schema);
    assert_eq!(
        one("export function f() {}").args_schema,
        json!({"type": "object", "properties": {}})
    );
}

#[test]
fn parameter_names_are_validated() {
    has_error(
        "export function f($x: string) {}",
        "Function 'f' has invalid parameter name '$x'",
    );
    has_error(
        "export function f(café: string) {}",
        "Function 'f' has invalid parameter name 'café'",
    );
    assert_eq!(
        one("export function f(_ok9: string) {}").param_names,
        ["_ok9"]
    );
}

#[test]
fn destructured_and_rest_params_rejected() {
    has_error("export function f({ a }: { a: string }) {}", "destructured");
    has_error("export function f([a]: string[]) {}", "destructured");
    has_error("export function f(...xs: string[]) {}", "rest parameter");
}

#[test]
fn import_policy_allows_relative_and_embedder_modules() {
    let ok = inspect_source_with(
        "import { a } from './a.ts';\nimport b from '../b';\nimport * as s from '@host/sdk';\nexport function f() {}",
        "toolkit.ts",
        &["@host/sdk".to_string()],
    );
    assert!(!ok.has_errors(), "{:#?}", ok.diagnostics);
    has_error(
        "import * as s from '@host/sdk';\nexport function f() {}",
        "'source' contains disallowed external import '@host/sdk'",
    );
    for bad in [
        "import x from 'lodash';",
        "import x from 'npm:x';",
        "import x from 'node:fs';",
        "import x from 'https://esm.sh/x';",
        "import x from '/etc/passwd';",
        "export * from 'lodash';",
        "import x = require('lodash');",
    ] {
        has_error(
            &format!("{bad}\nexport function f() {{}}"),
            "'source' contains disallowed external import",
        );
    }
    has_error(
        "export function f() {}\nexport { y } from 'npm:x';",
        "'source' contains disallowed external import 'npm:x'",
    );
    has_error(
        "export async function f() { return await import('lodash'); }",
        "disallowed external import 'lodash'",
    );
    has_error(
        "export async function f(m: string) { return await import(m); }",
        "computed specifier",
    );
    has_error(
        "export function f() { return require('./x'); }",
        "require() is not allowed",
    );
}

#[test]
fn syntax_errors_use_agentflow_wording() {
    let i = inspect("export function f( {\n");
    assert!(i.tools.is_empty());
    let d = &i.diagnostics[0];
    assert_eq!(d.severity, Severity::Error);
    assert!(
        d.message.starts_with(&format!(
            "JavaScript syntax error at line {}, column {}: ",
            d.line, d.column
        )),
        "{}",
        d.message
    );
    assert!(
        d.message
            .ends_with(". Correct the function and validate again."),
        "{}",
        d.message
    );
    assert_eq!(d.line, 2);
}

#[test]
fn columns_count_characters_not_bytes() {
    let i = inspect("const s = 'héllo wörld'; export function f(...r: string[]) {}");
    let d = i
        .diagnostics
        .iter()
        .find(|d| d.message.contains("rest parameter"))
        .unwrap();
    // The rest parameter starts 43 characters (45 bytes) into the line.
    assert_eq!((d.line, d.column), (1, 44));
}

#[test]
fn args_map_by_name() {
    let t = one("export function f(a: string, b?: number, c = 1) {}");
    let call: serde_json::Value =
        serde_json::from_str(&map_args(&t, &json!({"b": 2, "a": "x"})).unwrap()).unwrap();
    assert_eq!(call["names"], json!(["a", "b", "c"]));
    let e = map_args(&t, &json!({"b": 2})).unwrap_err().to_string();
    assert!(e.contains("needs the parameter \"a\""), "{e}");
    let e = map_args(&t, &json!({"a": "x", "zz": 1}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no parameter \"zz\""), "{e}");
    let none = one("export function g() {}");
    assert!(map_args(&none, &serde_json::Value::Null).is_ok());
}
