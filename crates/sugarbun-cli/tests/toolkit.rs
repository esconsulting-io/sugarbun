//! Toolkits: `inspect`, `bundle --toolkit`, and `run --export`.

mod common;

use std::io::Write;
use std::process::{Command, Stdio};

use common::*;
use serde_json::{Value, json};

const TOOLS: &str = r#"
/**
 * Greets someone.
 * @param who Who to greet
 */
export function greet(who: string, punctuation: string = "!") {
  return `hello ${who}${punctuation}`;
}

/** @name add_numbers */
export async function add(a: number, b?: number) {
  return a + (b ?? 100);
}

export function echo(first: string, second: unknown, third?: boolean) {
  return { first, second, third: third === undefined ? "undefined" : third };
}

/** Joins words. */
export const join = (words: string[], sep: string = " ") => words.join(sep);

export const shout = async function (text: string) {
  return text.toUpperCase();
};

/** Returns nothing. */
export function nothing() {}
"#;

fn toolkit() -> Tool {
    let t = Tool::new();
    t.file("tools.ts", TOOLS);
    t
}

fn with_stdin(args: &[&str], cwd: &std::path::Path, input: &str) -> Run {
    require_cgroup();
    let t = std::time::Instant::now();
    let mut child = Command::new(BIN)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        elapsed: t.elapsed(),
    }
}

#[test]
fn inspect_prints_previews() {
    let t = toolkit();
    let r = t.run(&["inspect", "tools.ts"]);
    let v = r.json();
    let names: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["greet", "add_numbers", "echo", "join", "shout", "nothing"]
    );
    assert_eq!(v["tools"][0]["description"], "Greets someone.");
    assert_eq!(v["tools"][0]["param_names"], json!(["who", "punctuation"]));
    assert_eq!(v["tools"][1]["export_name"], "add");
    assert_eq!(v["diagnostics"], json!([]));
}

#[test]
fn inspect_reports_structured_diagnostics_and_exits_3() {
    let t = Tool::new();
    t.file(
        "bad.ts",
        "import _ from 'lodash';\nexport function f($x: string) {}\n",
    );
    let r = t.run(&["inspect", "bad.ts"]);
    assert_eq!(r.code, 3, "{}", r.stderr);
    let v: Value = serde_json::from_str(&r.stdout).unwrap();
    let d = v["diagnostics"].as_array().unwrap();
    assert_eq!(d.len(), 2, "{d:#?}");
    assert_eq!(d[0]["severity"], "error");
    assert_eq!(
        (d[0]["line"].as_u64(), d[0]["column"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(
        d[0]["message"],
        "'source' contains disallowed external import 'lodash'"
    );
    assert_eq!(d[1]["line"], 2);
    assert_eq!(
        d[1]["message"],
        "Function 'f' has invalid parameter name '$x'"
    );
}

#[test]
fn inspect_from_stdin_and_from_a_toolkit_sugar() {
    let t = toolkit();
    let r = with_stdin(
        &["inspect", "-", "--name=x.js"],
        &t.path(),
        "export function f(a, b = 1) {}",
    );
    let v = r.json();
    assert_eq!(v["tools"][0]["args_schema"]["required"], json!(["a"]));

    let r = t.run(&["inspect", "-", "--name=nope.txt"]);
    assert_eq!(r.code, 3);

    t.run(&["bundle", "tools.ts", "--toolkit", "-o", "tools.sugar"])
        .ok();
    let from_sugar = t.run(&["inspect", "tools.sugar"]).json();
    let from_source = t.run(&["inspect", "tools.ts"]).json();
    assert_eq!(from_sugar["tools"], from_source["tools"]);

    t.run(&["bundle", "tools.ts", "-o", "plain.sugar"]).ok();
    let r = t.run(&["inspect", "plain.sugar"]);
    assert_eq!(r.code, 3);
    assert!(r.stdout.contains("no toolkit metadata"), "{}", r.stdout);
}

#[test]
fn bundle_a_toolkit_from_a_string_with_no_node_modules() {
    let t = Tool::new();
    let r = with_stdin(
        &["bundle", "-", "--toolkit", "-o", "out.sugar"],
        &t.path(),
        "/** Doubles. */\nexport function double(n: number) { return n * 2 }\n",
    );
    assert_eq!(r.code, 0, "{}", r.stderr);
    let r = t.run(&[
        "run",
        "out.sugar",
        "--export",
        "double",
        "--args",
        r#"{"n":21}"#,
    ]);
    assert_eq!(r.json(), json!(42));
    // Relative imports of a string have nothing to resolve to.
    let r = with_stdin(
        &["bundle", "-", "--toolkit", "-o", "-"],
        &t.path(),
        "import { x } from './x.ts';\nexport function f() { return x }\n",
    );
    assert_eq!(r.code, 3, "{}", r.stderr);
}

#[test]
fn toolkit_import_policy_applies_to_every_module() {
    let t = Tool::new();
    t.file("package.json", "{}");
    t.file(
        "node_modules/leftpad/package.json",
        r#"{"name":"leftpad","main":"index.js"}"#,
    );
    t.file("node_modules/leftpad/index.js", "export default (s) => s;");
    t.file(
        "helper.ts",
        "import pad from 'leftpad';\nexport const h = pad;\n",
    );
    t.file(
        "entry.ts",
        "import { h } from './helper.ts';\nexport function f() { return h('x') }\n",
    );
    // Not a toolkit: the installed package bundles.
    t.file(
        "plain.ts",
        "import pad from 'leftpad';\nexport default () => pad('x');\n",
    );
    t.run(&["bundle", "plain.ts", "-o", "-"]).ok();
    let r = t.run(&["bundle", "entry.ts", "--toolkit", "-o", "-"]);
    r.fails_with(3, "'source' contains disallowed external import 'leftpad'");
    assert!(r.stderr.contains("helper.ts"), "{}", r.stderr);
    t.file(
        "direct.ts",
        "import pad from 'leftpad';\nexport function f() { return pad('x') }\n",
    );
    let r = t.run(&["bundle", "direct.ts", "--toolkit", "-o", "-"]);
    r.fails_with(3, "'source' contains disallowed external import 'leftpad'");
}

#[test]
fn embedder_modules_are_bundled_and_allowed() {
    let t = Tool::new();
    t.file(
        "sdk.ts",
        "export const greet = (n: string): string => `hi ${n} from the host module`;\n",
    );
    t.file(
        "kit.ts",
        "import { greet } from '@host/sdk';\nexport function hello(n: string) { return greet(n) }\n",
    );
    let r = t.run(&["inspect", "kit.ts"]);
    assert_eq!(r.code, 3);
    assert!(
        r.stdout.contains("disallowed external import '@host/sdk'"),
        "{}",
        r.stdout
    );
    t.run(&["inspect", "kit.ts", "--module=@host/sdk"]).json();
    t.run(&["bundle", "kit.ts", "--toolkit", "-o", "-"])
        .fails_with(
            3,
            "'source' contains disallowed external import '@host/sdk'",
        );
    t.run(&[
        "bundle",
        "kit.ts",
        "--toolkit",
        "--module=@host/sdk=sdk.ts",
        "-o",
        "kit.sugar",
    ])
    .ok();
    let r = t.run(&[
        "run",
        "kit.sugar",
        "--export",
        "hello",
        "--args",
        r#"{"n":"ada"}"#,
    ]);
    assert_eq!(r.json(), json!("hi ada from the host module"));
    let r = t.run(&[
        "run",
        "kit.ts",
        "--export",
        "hello",
        "--module=@host/sdk=sdk.ts",
        "--args",
        r#"{"n":"bo"}"#,
    ]);
    assert_eq!(r.json(), json!("hi bo from the host module"));
    // A plain (non-toolkit) bundle can use one too.
    t.file(
        "plain.ts",
        "import { greet } from '@host/sdk';\nexport default () => greet('c');\n",
    );
    t.run(&[
        "bundle",
        "plain.ts",
        "--module=@host/sdk=sdk.ts",
        "-o",
        "plain.sugar",
    ])
    .ok();
    assert_eq!(
        t.run(&["run", "plain.sugar"]).json(),
        json!("hi c from the host module")
    );
    t.run(&["bundle", "kit.ts", "--module=./x=sdk.ts", "-o", "-"])
        .fails_with(2, "cannot name a virtual module");
}

#[test]
fn bundle_toolkit_fails_on_inspect_errors() {
    let t = Tool::new();
    t.file("t.ts", "export function f() {}\nexport default () => 1;\n");
    t.run(&["bundle", "t.ts", "--toolkit", "-o", "-"])
        .fails_with(3, "export default is not supported in a toolkit");
    t.file("none.ts", "export const f = 1;\n");
    t.run(&["bundle", "none.ts", "--toolkit", "-o", "-"])
        .fails_with(3, "No exported functions found in source");
}

#[test]
fn export_maps_named_args_to_positional_params() {
    let t = toolkit();
    let run = |args: &str| t.run(&["run", "tools.ts", "--export", "greet", "--args", args]);
    assert_eq!(run(r#"{"who":"ada"}"#).json(), json!("hello ada!"));
    assert_eq!(
        run(r#"{"punctuation":"?","who":"bo"}"#).json(),
        json!("hello bo?")
    );
    let r = t.run(&["run", "tools.ts", "--export", "add", "--args", r#"{"a":1}"#]);
    assert_eq!(r.json(), json!(101));
    let r = t.run(&[
        "run",
        "tools.ts",
        "--export",
        "echo",
        "--args",
        r#"{"second":{"k":[1]},"first":"f"}"#,
    ]);
    assert_eq!(
        r.json(),
        json!({"first": "f", "second": {"k": [1]}, "third": "undefined"})
    );
    let r = t.run(&[
        "run",
        "tools.ts",
        "--export",
        "join",
        "--args",
        r#"{"words":["a","b"]}"#,
    ]);
    assert_eq!(r.json(), json!("a b"));
    let r = t.run(&[
        "run",
        "tools.ts",
        "--export",
        "join",
        "--args",
        r#"{"sep":"-","words":["a","b"]}"#,
    ]);
    assert_eq!(r.json(), json!("a-b"));
    let r = t.run(&[
        "run",
        "tools.ts",
        "--export",
        "shout",
        "--args",
        r#"{"text":"hi"}"#,
    ]);
    assert_eq!(r.json(), json!("HI"));
    // A tool that returns nothing returns null.
    let r = t.run(&["run", "tools.ts", "--export", "nothing"]);
    assert_eq!(r.ok(), "null");
}

#[test]
fn export_argument_errors_are_usage_errors() {
    let t = toolkit();
    let run =
        |export: &str, args: &str| t.run(&["run", "tools.ts", "--export", export, "--args", args]);
    run("greet", "{}").fails_with(2, "greet needs the parameter \"who\"");
    run("greet", r#"{"who":"a","x":1}"#).fails_with(2, "greet has no parameter \"x\"");
    run("greet", r#"["a"]"#).fails_with(2, "must be a JSON object");
    run("greet", "{nope").fails_with(2, "--args is not valid JSON");
    run("add_numbers", r#"{"a":1}"#).fails_with(2, "no tool export \"add_numbers\"");
    run("default", "{}").fails_with(2, "no tool export \"default\"");
    let r = t.run(&["run", "tools.ts", "--export", "echo"]);
    r.fails_with(2, "needs the parameter \"first\"");
}

#[test]
fn export_on_a_sugar_needs_toolkit_metadata() {
    let t = toolkit();
    t.run(&["bundle", "tools.ts", "-o", "plain.sugar"]).ok();
    t.run(&[
        "run",
        "plain.sugar",
        "--export",
        "greet",
        "--args",
        r#"{"who":"x"}"#,
    ])
    .fails_with(2, "has no toolkit metadata");
    t.run(&["bundle", "tools.ts", "--toolkit", "-o", "kit.sugar"])
        .ok();
    let r = t.run(&[
        "run",
        "kit.sugar",
        "--export",
        "greet",
        "--args",
        r#"{"who":"x"}"#,
    ]);
    assert_eq!(r.json(), json!("hello x!"));
}

const NET: &str = r#"
async function probe(url: string) {
  try {
    await fetch(url);
    return "fetched";
  } catch (e) {
    return String(e && e.message);
  }
}

/** @allowNet a.sugarbun-test.example */
export async function with_tag(host: string) {
  return probe(`https://${host}/`);
}
"#;

fn probe(t: &Tool, host: &str, flags: &[&str]) -> String {
    let args = json!({ "host": host }).to_string();
    let mut argv = vec!["run", "net.ts", "--export", "with_tag", "--args", &args];
    argv.extend_from_slice(flags);
    t.run(&argv).json().as_str().unwrap().to_string()
}

fn granted(msg: &str) -> bool {
    !msg.contains("is not a granted host")
}

#[test]
fn network_comes_only_from_the_callers_grant() {
    let t = Tool::new();
    t.file("net.ts", NET);
    // @allowNet is a tag for the embedder; it grants nothing.
    let m = probe(&t, "a.sugarbun-test.example", &[]);
    assert!(
        m.contains("a.sugarbun-test.example:443 is not a granted host"),
        "{m}"
    );
    // The caller's grant is the whole grant: the host is granted (the
    // request then fails on DNS, after the grant check).
    let m = probe(
        &t,
        "b.sugarbun-test.example",
        &["--allow-net=b.sugarbun-test.example"],
    );
    assert!(granted(&m), "{m}");
    let m = probe(
        &t,
        "a.sugarbun-test.example",
        &["--allow-net=b.sugarbun-test.example"],
    );
    assert!(!granted(&m), "{m}");
}

#[test]
fn a_crafted_sugar_cannot_grant_itself_hosts() {
    let t = Tool::new();
    t.file("net.ts", NET);
    t.run(&["bundle", "net.ts", "--toolkit", "-o", "net.sugar"])
        .ok();
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(t.path().join("net.sugar")).unwrap())
            .unwrap();
    let tool = &mut v["toolkit"]["tools"][0];
    tool["network_allowlist"] = json!(["a.sugarbun-test.example"]);
    tool["allow_net"] = json!(["a.sugarbun-test.example"]);
    std::fs::write(t.path().join("crafted.sugar"), v.to_string()).unwrap();
    let args = json!({ "host": "a.sugarbun-test.example" }).to_string();
    let m = t
        .run(&[
            "run",
            "crafted.sugar",
            "--export",
            "with_tag",
            "--args",
            &args,
        ])
        .json();
    assert!(!granted(m.as_str().unwrap()), "{m}");
}

#[test]
fn internal_and_local_hosts_are_grantable() {
    let t = Tool::new();
    t.file("net.ts", NET);
    for host in ["metadata.google.internal", "printer.local", "1password.com"] {
        let flag = format!("--allow-net={host}");
        let m = probe(&t, host, &[&flag]);
        assert!(granted(&m), "{host}: {m}");
    }
}

#[test]
fn the_weather_example_inspects_and_runs_offline() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/toolkits/weather");
    let v = sugarbun(&["inspect", "weather.ts"], &dir, &[]).json();
    let tools = v["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 3);
    assert_eq!(tools[0]["export_name"], "convert_temperature");
    assert_eq!(tools[0]["args_schema"]["required"], json!(["value"]));
    assert!(
        tools[1]["jsdoc_tags"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "allowNet", "text": "api.open-meteo.com"})),
        "{}",
        tools[1]
    );
    assert_eq!(
        tools[1]["args_schema"]["properties"]["days"]["type"],
        "integer"
    );
    let r = sugarbun(
        &[
            "run",
            "weather.ts",
            "--export",
            "convert_temperature",
            "--args",
            r#"{"value":100}"#,
        ],
        &dir,
        &[],
    );
    assert_eq!(r.json(), json!({"value": 212, "unit": "F"}));
    let daily = json!({"daily": {"time": ["d1"], "temperature_2m_max": [5.12], "temperature_2m_min": [1], "precipitation_sum": [0]}});
    let r = sugarbun(
        &[
            "run",
            "weather.ts",
            "--export",
            "summarize_forecast",
            "--args",
            &daily.to_string(),
        ],
        &dir,
        &[],
    );
    assert_eq!(r.json(), json!(["d1: 1 to 5.1 °C, 0 mm"]));
}

#[test]
fn the_swapi_example_inspects_and_needs_its_grant() {
    let dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/toolkits/swapi");
    let v = sugarbun(&["inspect", "swapi.ts"], &dir, &[]).json();
    assert_eq!(v["diagnostics"], json!([]));
    let names: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "search_characters",
            "get_character",
            "search_planets",
            "get_planet",
            "list_films",
            "character_graph",
            "planet_graph"
        ]
    );
    for t in v["tools"].as_array().unwrap() {
        assert!(
            t["jsdoc_tags"]
                .as_array()
                .unwrap()
                .contains(&json!({"name": "allowNet", "text": "swapi.dev"})),
            "{t}"
        );
    }
    let graph = &v["tools"][5]["args_schema"];
    assert_eq!(graph["required"], json!(["character"]));
    assert_eq!(graph["properties"]["depth"]["type"], "integer");

    let r = sugarbun(
        &[
            "run",
            "swapi.ts",
            "--export",
            "character_graph",
            "--args",
            r#"{"character":"1"}"#,
        ],
        &dir,
        &[],
    );
    r.fails_with(1, "swapi.dev:443 is not a granted host");
}
