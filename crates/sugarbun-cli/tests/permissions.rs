//! Default deny, exact grants, and the flag shape.

mod common;
use common::*;

#[test]
fn bare_grants_grant_nothing_and_are_refused() {
    let t = Tool::new();
    t.file("x.js", "export default () => 1");
    t.run(&["run", "x.js", "--allow-net"])
        .fails_with(2, "a bare --allow-net grants nothing");
    t.run(&["run", "x.js", "--allow-env"])
        .fails_with(2, "a bare --allow-env grants nothing");
    t.run(&["run", "x.js", "--allow-read"])
        .fails_with(2, "a bare --allow-read grants nothing");
    t.run(&["run", "x.js", "--allow-net="])
        .fails_with(2, "grants nothing");
    t.run(&["run", "x.js", "--allow-net=*.example.com"])
        .fails_with(2, "exact hosts only");
    t.run(&["run", "x.js", "--allow-net=https://api.example.com"])
        .fails_with(2, "exact hosts only");
    t.run(&["run", "x.js", "--allow-net=api.example.com:0"])
        .fails_with(2, "invalid port");
    t.run(&["run", "x.js", "--ca-cert"])
        .fails_with(2, "--ca-cert needs a value");
    // Host:port and IP literals are valid grants.
    t.run(&[
        "run",
        "x.js",
        "--allow-net=api.example.com:8443,10.0.0.1,[::1]:8443",
    ])
    .ok();
}

#[test]
fn flags_before_or_after_the_file() {
    let t = Tool::new();
    t.file("e.ts", "export default () => sugarbun.env.get('API_TOKEN')");
    let env = [("API_TOKEN", "tok")];
    assert_eq!(
        t.run_env(&["run", "e.ts", "--allow-env=API_TOKEN"], &env)
            .ok(),
        "\"tok\""
    );
    assert_eq!(
        t.run_env(&["run", "--allow-env=API_TOKEN", "e.ts"], &env)
            .ok(),
        "\"tok\""
    );
}

#[test]
fn env_only_sees_granted_names() {
    let t = Tool::new();
    t.file(
        "show-env.ts",
        "export default function () {\n  console.log('reading the token');\n  return [sugarbun.env.get('API_TOKEN'), sugarbun.env.get('OTHER'), sugarbun.env.get('HOME'), sugarbun.env.get('UNSET_ONE')];\n}\n",
    );
    let env = [("API_TOKEN", "secret-token"), ("OTHER", "nope")];
    let r = t.run_env(
        &["run", "show-env.ts", "--allow-env=API_TOKEN,UNSET_ONE"],
        &env,
    );
    assert_eq!(r.ok(), r#"["secret-token",null,null,null]"#);
    assert!(r.stderr.contains("reading the token"));
    let r = t.run_env(&["run", "show-env.ts"], &env);
    assert_eq!(r.ok(), "[null,null,null,null]");
}

#[test]
fn no_deno_or_node_namespaces() {
    let t = Tool::new();
    t.file(
        "g.js",
        "export default () => [typeof Deno, typeof globalThis.process, typeof globalThis.require, typeof globalThis.Buffer, typeof globalThis.global, typeof globalThis.__sugarbun_entry]",
    );
    assert_eq!(
        t.run(&["run", "g.js"]).ok(),
        r#"["undefined","undefined","undefined","undefined","undefined","undefined"]"#
    );
    // No throwing getter: a computed lookup is a plain undefined.
    t.file(
        "c.js",
        "export default () => [globalThis['process'], 'process' in globalThis]",
    );
    assert_eq!(t.run(&["run", "c.js"]).ok(), "[null,false]");
}

#[test]
#[cfg(target_os = "linux")]
fn worker_environment_is_empty() {
    // /proc/self/environ of the worker, read through the read grant.
    let t = Tool::new();
    t.file(
        "environ.js",
        "export default () => sugarbun.readText('/proc/self/environ').length",
    );
    let r = t.run_env(
        &["run", "environ.js", "--allow-read=/proc"],
        &[("LEAKY", "value")],
    );
    assert_eq!(r.ok(), "0", "the worker inherited an environment");
}

fn notes_tool() -> Tool {
    let t = Tool::new();
    t.file("notes/hello.txt", "hello note");
    t.file("notes/sub/deep.txt", "deep");
    t.file("secret.txt", "secret");
    std::os::unix::fs::symlink(t.path().join("secret.txt"), t.path().join("notes/link.txt"))
        .unwrap();
    std::os::unix::fs::symlink(t.path(), t.path().join("notes/up")).unwrap();
    t.file(
        "read-note.ts",
        r#"export default function (a: { path: string, bytes?: boolean }) {
  try {
    if (a.bytes) return Array.from(sugarbun.readBytes(a.path));
    return sugarbun.readText(a.path);
  } catch (e) { return { name: e.name, message: e.message }; }
}"#,
    );
    t
}

#[test]
fn read_inside_the_prefix() {
    let t = notes_tool();
    let args = r#"{"path":"./notes/hello.txt"}"#;
    assert_eq!(
        t.run(&[
            "run",
            "read-note.ts",
            "--allow-read=./notes",
            "--args",
            args
        ])
        .ok(),
        "\"hello note\""
    );
    let args = r#"{"path":"notes/sub/deep.txt","bytes":true}"#;
    assert_eq!(
        t.run(&[
            "run",
            "read-note.ts",
            "--allow-read=./notes",
            "--args",
            args
        ])
        .ok(),
        "[100,101,101,112]"
    );
    let abs = format!(r#"{{"path":"{}/notes/hello.txt"}}"#, t.path().display());
    assert_eq!(
        t.run(&[
            "run",
            "read-note.ts",
            "--allow-read=./notes",
            "--args",
            &abs
        ])
        .ok(),
        "\"hello note\""
    );
}

#[test]
fn read_escapes_are_denied() {
    let t = notes_tool();
    for path in [
        "./secret.txt",
        "./notes/../secret.txt",
        "./notes/link.txt",
        "./notes/up/secret.txt",
        "/etc/passwd",
        "notes",
    ] {
        let args = format!(r#"{{"path":"{path}"}}"#);
        let v = t
            .run(&[
                "run",
                "read-note.ts",
                "--allow-read=./notes",
                "--args",
                &args,
            ])
            .json();
        let name = v["name"].as_str().unwrap_or("");
        assert!(
            name == "PermissionDenied" || (path == "notes" && name == "TypeError"),
            "{path}: {v}"
        );
    }
}

#[test]
fn read_without_a_grant_is_denied() {
    let t = notes_tool();
    let v = t
        .run(&[
            "run",
            "read-note.ts",
            "--args",
            r#"{"path":"./notes/hello.txt"}"#,
        ])
        .json();
    assert_eq!(v["name"], "PermissionDenied");
}

#[test]
fn missing_files_inside_the_prefix_say_not_found() {
    let t = notes_tool();
    let v = t
        .run(&[
            "run",
            "read-note.ts",
            "--allow-read=./notes",
            "--args",
            r#"{"path":"./notes/nope.txt"}"#,
        ])
        .json();
    assert_eq!(v["name"], "NotFound");
    let v = t
        .run(&[
            "run",
            "read-note.ts",
            "--allow-read=./notes",
            "--args",
            r#"{"path":"./nope.txt"}"#,
        ])
        .json();
    assert_eq!(v["name"], "PermissionDenied");
}

#[test]
fn read_prefix_must_exist() {
    let t = notes_tool();
    t.run(&[
        "run",
        "read-note.ts",
        "--allow-read=./does-not-exist",
        "--args",
        "{}",
    ])
    .fails_with(2, "does-not-exist");
}

#[test]
fn same_grants_for_source_and_sugar() {
    let t = notes_tool();
    let b = t.run(&["bundle", "read-note.ts", "-o", "read-note.sugar"]);
    b.ok();
    let args = r#"{"path":"./notes/hello.txt"}"#;
    assert_eq!(
        t.run(&[
            "run",
            "read-note.sugar",
            "--allow-read=./notes",
            "--args",
            args
        ])
        .ok(),
        "\"hello note\""
    );
    let v = t.run(&["run", "read-note.sugar", "--args", args]).json();
    assert_eq!(v["name"], "PermissionDenied");
}
