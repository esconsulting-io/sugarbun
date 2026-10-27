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

#[test]
fn exported_functions_are_tools() {
    let i = inspect(
        "export function a() { return 1 }\nexport async function b() {}\nfunction hidden() {}\nexport default function () {}\n",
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
    assert!(!i.has_errors(), "{:#?}", i.diagnostics);
    assert!(i.diagnostics.is_empty(), "{:#?}", i.diagnostics);
    let names: Vec<_> = i.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["add", "sub_numbers", "noDoc", "alsoAdd"]);
    let add = &i.tools[0];
    assert_eq!(add.export_name, "add");
    assert_eq!(add.description, "Adds.");
    assert_eq!(add.tags, ["math"]);
    assert_eq!(add.param_names, ["a", "b"]);
    assert_eq!(add.args_schema["required"], json!(["a"]));
    assert_eq!(
        add.args_schema["properties"]["a"],
        json!({"type": "number", "description": "First"})
    );
    assert_eq!(add.line, 6);
    assert_eq!(i.tools[1].export_name, "sub");
    assert_eq!(i.tools[1].args_schema["required"], json!(["a"]));
    assert_eq!(i.tools[2].description, "noDoc");
    assert_eq!(
        i.tools[2].args_schema["properties"]["x"],
        json!({"type": "array", "items": {"type": "string"}})
    );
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
        "duplicate tool name",
    );
    has_error(
        "/** @sourceType x */\nexport const f = () => 1;",
        "@sourceType",
    );
    let t = one("/** @allowNet api.example.com */\nexport const f = async () => 1;");
    assert_eq!(t.network_allowlist, ["api.example.com"]);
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
    assert_eq!(i.tools[0].param_names, ["n"]);
}

#[test]
fn zero_tools_is_an_error() {
    for src in [
        "",
        "const x = 1;",
        "export const y = 2;",
        "export default () => 1;",
    ] {
        let i = inspect(src);
        assert_eq!(
            i.diagnostics.last().map(|d| d.message.as_str()),
            Some("No exported functions found in source"),
            "{src:?}"
        );
        assert!(i.has_errors());
    }
}

#[test]
fn name_tag_and_export_name() {
    assert_eq!(
        one("/** @name lookup_city */\nexport function f() {}").name,
        "lookup_city"
    );
    let t = one("export function get_weather() {}");
    assert_eq!(t.name, "get_weather");
    assert_eq!(t.export_name, "get_weather");
}

#[test]
fn tool_names_are_validated() {
    has_error("/** @name 9lives */\nexport function f() {}", "must match");
    has_error(
        "/** @name has-dash */\nexport function f() {}",
        "must match",
    );
    has_error("/** @name */\nexport function f() {}", "must match");
    let long = "a".repeat(129);
    has_error(
        &format!("/** @name {long} */\nexport function f() {{}}"),
        "must match",
    );
    let ok = "a".repeat(128);
    assert_eq!(
        one(&format!("/** @name {ok} */\nexport function f() {{}}")).name,
        ok
    );
    assert_eq!(one("/** @name _x9 */\nexport function f() {}").name, "_x9");
}

#[test]
fn duplicate_names_rejected() {
    has_error(
        "/** @name same */\nexport function a() {}\n/** @name same */\nexport function b() {}",
        "duplicate tool name \"same\"",
    );
    has_error(
        "/** @name b */\nexport function a() {}\nexport function b() {}",
        "duplicate tool name \"b\"",
    );
}

#[test]
fn description_precedence() {
    let t = one(
        "/**\n * Body text.\n * More.\n * @description From the tag\n */\nexport function f() {}",
    );
    assert_eq!(t.description, "From the tag");
    let t = one("/**\n * Body text.\n * More.\n */\nexport function f() {}");
    assert_eq!(t.description, "Body text.\nMore.");
    let t = one("export function get_the_weather() {}");
    assert_eq!(t.description, "get the weather");
    let t = one("/** @tags a */\nexport function get_x() {}");
    assert_eq!(t.description, "get x");
    // A plain comment is not JSDoc.
    let t = one("/* not jsdoc */\nexport function get_x() {}");
    assert_eq!(t.description, "get x");
    // JSDoc separated by code does not attach.
    let t = one("/** Stray. */\nconst k = 1;\nexport function get_x() {}");
    assert_eq!(t.description, "get x");
}

#[test]
fn other_tags() {
    let t = one(
        "/**\n * Thing.\n * @tags weather, forecast, weather\n * @category Weather\n * @icon cloud\n * @timelineSource weather_api\n * @requireApproval true\n */\nexport function f() {}",
    );
    assert_eq!(t.tags, ["weather", "forecast"]);
    assert_eq!(t.category.as_deref(), Some("Weather"));
    assert_eq!(t.icon.as_deref(), Some("cloud"));
    assert_eq!(t.timeline_source.as_deref(), Some("weather_api"));
    assert!(t.require_approval);
    let t = one("/** @group Tools\n * @tags a b */\nexport function f() {}");
    assert_eq!(t.category.as_deref(), Some("Tools"));
    assert_eq!(t.tags, ["a", "b"]);
    assert!(!t.require_approval);
    assert!(!one("/** @requireApproval false */\nexport function f() {}").require_approval);
    has_error(
        "/** @requireApproval maybe */\nexport function f() {}",
        "@requireApproval",
    );
}

#[test]
fn source_type_tag_rejected() {
    let i = inspect("/**\n * @sourceType system\n */\nexport function f() {}");
    let d = i
        .diagnostics
        .iter()
        .find(|d| d.message.contains("@sourceType"))
        .unwrap();
    assert_eq!((d.severity, d.line), (Severity::Error, 2));
    assert!(i.tools.is_empty());
}

#[test]
fn integration_dependencies() {
    let t = one(
        "/**\n * @integrationDependencies.github required\n * @integrationDependencies.slack optional\n */\nexport function f() {}",
    );
    assert_eq!(
        t.integration_dependencies,
        [
            IntegrationDependency {
                integration_id: "github".into(),
                mode: "required".into()
            },
            IntegrationDependency {
                integration_id: "slack".into(),
                mode: "optional".into()
            },
        ]
    );
    has_error(
        "/** @integrationDependencies.github sometimes */\nexport function f() {}",
        "takes required or optional",
    );
    has_error(
        "/** @integrationDependencies. required */\nexport function f() {}",
        "invalid integration id",
    );
    has_error(
        "/**\n * @integrationDependencies.a required\n * @integrationDependencies.a optional\n */\nexport function f() {}",
        "declared twice",
    );
}

#[test]
fn allow_net_forms() {
    let t = one("/** @allowNet api.example.com, Data.Example.org */\nexport function f() {}");
    assert_eq!(t.network_allowlist, ["api.example.com", "data.example.org"]);
    let t =
        one("/** @allowNet [\"api.example.com\", \"api.example.com\"] */\nexport function f() {}");
    assert_eq!(t.network_allowlist, ["api.example.com"]);
    assert!(one("export function f() {}").network_allowlist.is_empty());
}

#[test]
fn allow_net_rejects_ips_localhost_wildcards_and_more_than_ten() {
    for bad in [
        "1.2.3.4",
        "[::1]",
        "::1",
        "localhost",
        "api.localhost",
        "printer.local",
        "svc.internal",
        "*.example.com",
        "https://api.example.com",
        "api.example.com:8443",
        "api.example.com/path",
        "intranet",
        "-bad.example.com",
        "a..b",
        "1.2.3",
    ] {
        has_error(
            &format!("/** @allowNet {bad} */\nexport function f() {{}}"),
            "@allowNet on f",
        );
    }
    has_error(
        "/** @allowNet [1, 2] */\nexport function f() {}",
        "not a JSON array",
    );
    has_error("/** @allowNet */\nexport function f() {}", "lists no hosts");
    let eleven: Vec<String> = (0..11).map(|i| format!("h{i}.example.com")).collect();
    has_error(
        &format!(
            "/** @allowNet {} */\nexport function f() {{}}",
            eleven.join(",")
        ),
        "at most 10",
    );
    let ten = &eleven[..10];
    assert_eq!(
        one(&format!(
            "/** @allowNet {} */\nexport function f() {{}}",
            ten.join(",")
        ))
        .network_allowlist
        .len(),
        10
    );
}

#[test]
fn param_types_to_schema() {
    let t = one(
        "export function f(s: string, n: number, b: boolean, i: integer, a: any, u: unknown, v: void, \
         arr: string[], nested: number[][], obj: { city: string; days?: number }, \
         rec: Record<string, number>, untyped, un: string | number, named: Options, lit: 'a', \
         paren: (string), gen: Array<boolean>) {}",
    );
    let p = &t.args_schema["properties"];
    assert_eq!(p["s"], json!({"type": "string"}));
    assert_eq!(p["n"], json!({"type": "number"}));
    assert_eq!(p["b"], json!({"type": "boolean"}));
    assert_eq!(p["i"], json!({"type": "integer"}));
    assert_eq!(p["a"], json!({}));
    assert_eq!(p["u"], json!({}));
    assert_eq!(p["v"], json!({}));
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
    for k in ["untyped", "un", "named", "lit"] {
        assert_eq!(p[k], json!({"type": "string"}), "{k}");
    }
    assert_eq!(p["paren"], json!({"type": "string"}));
    assert_eq!(
        p["gen"],
        json!({"type": "array", "items": {"type": "boolean"}})
    );
    assert_eq!(t.args_schema["type"], "object");
}

#[test]
fn required_unless_default_or_optional_and_order_kept() {
    let t =
        one("export function f(zeta: string, alpha?: number, mid = 3, last: boolean = true) {}");
    assert_eq!(t.param_names, ["zeta", "alpha", "mid", "last"]);
    assert_eq!(t.args_schema["required"], json!(["zeta"]));
    let t = one("export function f() {}");
    assert_eq!(
        t.args_schema,
        json!({"type": "object", "properties": {}, "required": []})
    );
}

#[test]
fn param_descriptions() {
    let t = one(
        "/**\n * @param city The city name\n * @param {number} days - How many days\n * @param [units] Units\n */\nexport function f(city: string, days: number, units?: string) {}",
    );
    let p = &t.args_schema["properties"];
    assert_eq!(p["city"]["description"], "The city name");
    assert_eq!(p["days"]["description"], "How many days");
    assert_eq!(p["units"]["description"], "Units");
    assert_eq!(p["days"]["type"], "number");
}

#[test]
fn destructured_and_rest_params_rejected() {
    has_error("export function f({ a }: { a: string }) {}", "destructured");
    has_error("export function f([a]: string[]) {}", "destructured");
    has_error("export function f(...xs: string[]) {}", "rest parameter");
}

#[test]
fn javascript_files_parse_without_types() {
    let i = inspect_source("/** Hi. */\nexport function f(a, b = 2) {}", "tool.js");
    assert!(!i.has_errors(), "{:#?}", i.diagnostics);
    assert_eq!(i.tools[0].args_schema["required"], json!(["a"]));
    assert_eq!(
        i.tools[0].args_schema["properties"]["b"],
        json!({"type": "string"})
    );
}

#[test]
fn import_policy() {
    let ok = inspect(
        "import { a } from './a.ts';\nimport b from '../b';\nimport * as s from '@agentflow/sandbox';\nexport function f() {}",
    );
    assert!(!ok.has_errors(), "{:#?}", ok.diagnostics);
    for bad in [
        "import x from 'lodash';",
        "import x from 'node:fs';",
        "import x from '@agentflow/sandbox/internal';",
        "import x from 'https://esm.sh/x';",
        "import x from '/etc/passwd';",
        "export * from 'lodash';",
        "export { y } from 'lodash';",
        "import x = require('lodash');",
    ] {
        has_error(
            &format!("{bad}\nexport function f() {{}}"),
            "is not allowed in a toolkit",
        );
    }
    has_error(
        "export async function f() { return await import('lodash'); }",
        "\"lodash\" is not allowed",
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
fn syntax_errors_are_structured_diagnostics() {
    let i = inspect("export function f( {\n");
    assert!(i.tools.is_empty());
    let d = &i.diagnostics[0];
    assert_eq!(d.severity, Severity::Error);
    assert!(d.message.starts_with("syntax error:"), "{}", d.message);
    assert_eq!(d.line, 2);
    let json = serde_json::to_value(&i).unwrap();
    assert_eq!(json["diagnostics"][0]["severity"], "error");
    assert!(json["diagnostics"][0]["column"].is_u64());
}

#[test]
fn diagnostics_have_positions() {
    let i = inspect("export function ok() {}\nexport function bad(...r: string[]) {}");
    let d = i
        .diagnostics
        .iter()
        .find(|d| d.message.contains("rest parameter"))
        .unwrap();
    assert_eq!((d.line, d.column), (2, 21));
    assert_eq!(i.tools.len(), 1);
}

#[test]
fn preview_serializes_with_every_field() {
    let t = one("export function f(a: string) {}");
    let v = serde_json::to_value(&t).unwrap();
    for k in [
        "export_name",
        "name",
        "description",
        "args_schema",
        "param_names",
        "integration_dependencies",
        "network_allowlist",
        "tags",
        "category",
        "icon",
        "timeline_source",
        "require_approval",
        "line",
    ] {
        assert!(v.get(k).is_some(), "{k}");
    }
}

#[test]
fn args_map_by_name() {
    let t = one("export function f(a: string, b?: number, c = 1) {}");
    let call: serde_json::Value =
        serde_json::from_str(&map_args(&t, &json!({"b": 2, "a": "x"})).unwrap()).unwrap();
    assert_eq!(call["names"], json!(["a", "b", "c"]));
    assert_eq!(call["args"], json!({"a": "x", "b": 2}));
    let e = map_args(&t, &json!({"b": 2})).unwrap_err().to_string();
    assert!(e.contains("needs the parameter \"a\""), "{e}");
    let e = map_args(&t, &json!({"a": "x", "zz": 1}))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no parameter \"zz\""), "{e}");
    let e = map_args(&t, &json!([1])).unwrap_err().to_string();
    assert!(e.contains("JSON object"), "{e}");
    let none = one("export function g() {}");
    assert!(map_args(&none, &serde_json::Value::Null).is_ok());
}

#[test]
fn net_grants_intersect() {
    let t = one("/** @allowNet a.example.com, b.example.com */\nexport function f() {}");
    let mut cli = Grants::default();
    let g = effective_grants(&t, &cli);
    let hosts: Vec<String> = g.net.iter().map(|n| n.to_string()).collect();
    assert_eq!(hosts, ["a.example.com:443", "b.example.com:443"]);
    cli.add_net_host("b.example.com").unwrap();
    cli.add_net_host("c.example.com").unwrap();
    cli.add_env_name("TOKEN").unwrap();
    let g = effective_grants(&t, &cli);
    let hosts: Vec<String> = g.net.iter().map(|n| n.to_string()).collect();
    assert_eq!(hosts, ["b.example.com:443"]);
    assert_eq!(g.env_names, ["TOKEN"]);
    let none = one("export function f() {}");
    assert!(effective_grants(&none, &cli).net.is_empty());
    assert!(effective_grants(&none, &Grants::default()).net.is_empty());
}
