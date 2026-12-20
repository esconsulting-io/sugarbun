//! The stdout/stderr contract: stdout is `JSON.stringify` of the return
//! value and nothing else; logs and errors are stderr; a failure leaves
//! stdout empty and exits non-zero.

mod common;
use common::*;

#[test]
fn end_of_options_preserves_literal_inputs() {
    let t = Tool::new();
    assert_eq!(t.run(&["eval", "--timeout-s=5", "--", "-1"]).ok(), "-1");
    t.file("-tool.ts", "export default () => 42;");
    assert_eq!(t.run(&["run", "--", "-tool.ts"]).ok(), "42");
    t.run(&["eval", "--unknown", "1"])
        .fails_with(2, "unknown flag");
    assert_eq!(t.run(&["eval", "1", "--timeout-s=5"]).ok(), "1");
}

#[test]
fn hello_world_is_the_only_stdout() {
    let t = Tool::new();
    t.file(
        "hello.ts",
        "export default function () {\n  return \"hello from sugarbun\";\n}\n",
    );
    let r = t.run(&["run", "hello.ts"]);
    assert_eq!(r.ok(), "\"hello from sugarbun\"");
}

#[test]
fn console_goes_to_stderr() {
    let t = Tool::new();
    t.file(
        "log.ts",
        "export default function () {\n  console.log('this is a log');\n  console.error('an error line', { a: 1 });\n  console.warn('warned');\n  return { ok: true, n: 2 };\n}\n",
    );
    let r = t.run(&["run", "log.ts"]);
    assert_eq!(r.ok(), r#"{"ok":true,"n":2}"#);
    assert!(r.stderr.contains("this is a log"));
    assert!(r.stderr.contains("an error line { a: 1 }"));
    assert!(r.stderr.contains("warned"));
}

#[test]
fn throw_means_empty_stdout_and_nonzero_exit() {
    let t = Tool::new();
    t.file("throw.ts", "function inner(x: number): number {\n  throw new TypeError('bad input ' + x);\n}\nexport default function () { console.log('before'); return inner(3); }\n");
    let r = t.run(&["run", "throw.ts"]);
    r.fails_with(1, "TypeError: bad input 3");
    assert!(r.stderr.contains("before"));
    // The stack points at the original TypeScript, not the bundle.
    assert!(r.stderr.contains("throw.ts:2:"), "{}", r.stderr);
}

#[test]
fn async_rejection_fails() {
    let t = Tool::new();
    t.file(
        "rej.js",
        "export default async () => { await null; throw new RangeError('later'); }",
    );
    t.run(&["run", "rej.js"]).fails_with(1, "RangeError: later");
    t.file("str.js", "export default () => { throw 'a string'; }");
    t.run(&["run", "str.js"]).fails_with(1, "a string");
}

#[test]
fn non_json_results_fail() {
    let t = Tool::new();
    for (name, body, needle) in [
        ("f.js", "export default () => () => 1", "function"),
        ("b.js", "export default () => 10n", "bigint"),
        ("s.js", "export default () => Symbol('x')", "symbol"),
        (
            "c.js",
            "export default () => { const a = {}; a.a = a; return a; }",
            "JSON",
        ),
        (
            "j.js",
            "export default () => ({ toJSON() { return undefined } })",
            "no JSON form",
        ),
    ] {
        t.file(name, body);
        t.run(&["run", name]).fails_with(1, needle);
    }
}

#[test]
fn json_values_of_every_kind() {
    let t = Tool::new();
    for (body, expected) in [
        ("null", "null"),
        ("undefined", "null"),
        ("void 0", "null"),
        ("true", "true"),
        ("1.5", "1.5"),
        ("'s\"q'", r#""s\"q""#),
        ("[1, 'a', null]", r#"[1,"a",null]"#),
        ("({ nested: { arr: [{}] } })", r#"{"nested":{"arr":[{}]}}"#),
    ] {
        t.file("v.js", &format!("export default () => {body}"));
        assert_eq!(t.run(&["run", "v.js"]).ok(), expected, "for {body}");
    }
}

#[test]
fn args_are_the_single_argument() {
    let t = Tool::new();
    t.file(
        "args.ts",
        "export default async function (a: { n: number }) { return { got: a, double: a.n * 2 }; }",
    );
    assert_eq!(
        t.run(&["run", "args.ts", "--args", r#"{"n":21}"#]).ok(),
        r#"{"got":{"n":21},"double":42}"#
    );
    assert_eq!(
        t.run(&["run", "--args={\"n\":1}", "args.ts"]).json()["double"],
        2
    );
    t.file("none.js", "export default (...a) => a.length");
    assert_eq!(t.run(&["run", "none.js"]).ok(), "0");
    let r = t.run(&["run", "args.ts", "--args", "{nope"]);
    r.fails_with(2, "--args is not valid JSON");
}

#[test]
fn top_level_await_and_local_imports() {
    let t = Tool::new();
    t.file(
        "lib/math.ts",
        "export const add = (a: number, b: number): number => a + b;\n",
    );
    t.file("tla.ts", "import { add } from './lib/math';\nconst base: number = await Promise.resolve(40);\nexport default () => add(base, 2);\n");
    assert_eq!(t.run(&["run", "tla.ts"]).ok(), "42");
}

#[test]
fn mjs_and_cjs_entries() {
    let t = Tool::new();
    t.file("a.mjs", "export default () => 'mjs'");
    assert_eq!(t.run(&["run", "a.mjs"]).ok(), "\"mjs\"");
    t.file("b.cjs", "module.exports = () => 'cjs';");
    let r = t.run(&["run", "b.cjs"]);
    assert_eq!(r.ok(), "\"cjs\"");
}

#[test]
fn missing_default_export_fails() {
    let t = Tool::new();
    t.file("nodefault.ts", "export const x = 1;");
    t.run(&["run", "nodefault.ts"])
        .fails_with(1, "default export is not a function");
}

#[test]
fn eval_one_off_expression() {
    let t = Tool::new();
    assert_eq!(t.run(&["eval", "1 + 1"]).ok(), "2");
    assert_eq!(
        t.run(&["eval", "Promise.resolve([1, 2].map(x => x * 3))"])
            .ok(),
        "[3,6]"
    );
    let r = t.run(&["eval", "console.log('side'); ({ a: 1 })"]);
    assert_eq!(r.ok(), r#"{"a":1}"#);
    assert!(r.stderr.contains("side"));
    assert_eq!(t.run(&["eval", "undefined"]).ok(), "null");
    t.run(&["eval", "throw new Error('boom')"])
        .fails_with(1, "Error: boom");
    t.run(&["eval", "let = ;"]).fails_with(1, "SyntaxError");
}

#[test]
fn extension_is_the_whole_dispatch() {
    let t = Tool::new();
    t.file("tool.txt", "export default () => 1");
    t.run(&["run", "tool.txt"]).fails_with(2, ".sugar");
    t.run(&["run", "missing.ts"]).fails_with(2, "missing.ts");
}

#[test]
fn usage_errors() {
    let t = Tool::new();
    t.file("x.js", "export default () => 1");
    t.run(&["run"]).fails_with(2, "missing file");
    t.run(&["run", "x.js", "--nope"])
        .fails_with(2, "unknown flag --nope");
    t.run(&["frobnicate"]).fails_with(2, "unknown command");
    t.run(&["run", "x.js", "--timeout-s=0"])
        .fails_with(2, "--timeout-s");
    t.run(&["run", "x.js", "--memory-mb=abc"])
        .fails_with(2, "--memory-mb");
    t.run(&["run", "x.js", "--cpu=0"]).fails_with(2, "--cpu");
}

#[test]
fn syntax_error_in_source_fails_before_the_worker() {
    let t = Tool::new();
    t.file("bad.ts", "export default function ( {");
    let r = t.run(&["run", "bad.ts"]);
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stdout.is_empty());
}
