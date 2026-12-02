//! `--allow-write`: parent-brokered writes beneath granted directories and files.

mod common;
use common::*;

const TOOL: &str = r#"export default function (a: { op: string, path: string, text?: string, mode?: string, recursive?: boolean }) {
  try {
    if (a.op === "text") sugarbun.writeText(a.path, a.text ?? "", a.mode ? { mode: a.mode } : undefined);
    else if (a.op === "bytes") sugarbun.writeBytes(a.path, new Uint8Array([104, 105]));
    else if (a.op === "mkdir") sugarbun.mkdir(a.path, { recursive: !!a.recursive });
    else if (a.op === "read") return sugarbun.readText(a.path);
    return "ok";
  } catch (e) { return { name: e.name, message: e.message }; }
}"#;

fn write_tool() -> Tool {
    let t = Tool::new();
    std::fs::create_dir_all(t.path().join("out")).unwrap();
    std::fs::create_dir_all(t.path().join("other")).unwrap();
    t.file("w.ts", TOOL);
    t
}

fn call(t: &Tool, grants: &[&str], args: serde_json::Value) -> serde_json::Value {
    let args = args.to_string();
    let mut argv = vec!["run", "w.ts", "--args", &args];
    argv.extend_from_slice(grants);
    t.run(&argv).json()
}

fn name(v: &serde_json::Value) -> &str {
    v["name"].as_str().unwrap_or("")
}

#[test]
fn bare_missing_and_broad_write_grants_are_usage_errors() {
    let t = write_tool();
    t.run(&["run", "w.ts", "--allow-write"])
        .fails_with(2, "a bare --allow-write grants nothing");
    t.run(&["run", "w.ts", "--allow-write="])
        .fails_with(2, "grants nothing");
    t.run(&["run", "w.ts", "--allow-write=./missing"])
        .fails_with(2, "--allow-write=./missing");
    t.run(&["run", "w.ts", "--allow-write=/tmp"])
        .fails_with(2, "too broad");
    t.run(&["run", "w.ts", "--allow-write=/etc/ssl"])
        .fails_with(2, "system directory");
    // The test directory sits directly under the temp root, so its parent is
    // also "too broad"; either way a parent of the working directory is refused.
    t.run(&["run", "w.ts", "--allow-write=.."])
        .fails_with(2, "--allow-write=..: ");
    t.run(&["bundle", "w.ts", "--allow-write=./out"])
        .fails_with(2, "does not apply to this command");
}

#[test]
fn creates_files_and_directories_inside_the_grant() {
    let t = write_tool();
    let g = ["--allow-write=./out"];
    let mk = serde_json::json!({"op":"mkdir","path":"out/a/b","recursive":true});
    assert_eq!(call(&t, &g, mk), "ok");
    let w = serde_json::json!({"op":"text","path":"out/a/b/x.txt","text":"hello"});
    assert_eq!(call(&t, &g, w.clone()), "ok");
    assert_eq!(
        std::fs::read_to_string(t.path().join("out/a/b/x.txt")).unwrap(),
        "hello"
    );
    assert_eq!(name(&call(&t, &g, w)), "AlreadyExists");
    let o = serde_json::json!({"op":"text","path":"out/a/b/x.txt","text":"new","mode":"overwrite"});
    assert_eq!(call(&t, &g, o), "ok");
    assert_eq!(
        std::fs::read_to_string(t.path().join("out/a/b/x.txt")).unwrap(),
        "new"
    );
    let abs = t.path().join("out/bytes.bin");
    let b = serde_json::json!({"op":"bytes","path":abs});
    assert_eq!(call(&t, &g, b), "ok");
    assert_eq!(std::fs::read(&abs).unwrap(), b"hi");
    let bad = serde_json::json!({"op":"text","path":"out/y","mode":"append"});
    assert_eq!(name(&call(&t, &g, bad)), "TypeError");
}

#[test]
fn writes_outside_the_grant_or_without_one_are_denied() {
    let t = write_tool();
    std::os::unix::fs::symlink(t.path().join("other"), t.path().join("out/esc")).unwrap();
    for (grants, path, expected) in [
        (&["--allow-write=./out"][..], "other/x", "PermissionDenied"),
        (
            &["--allow-write=./out"][..],
            "out/esc/x",
            "PermissionDenied",
        ),
        (&["--allow-write=./out"][..], "out/../other/x", "TypeError"),
        (&["--allow-write=./out"][..], "/etc/x", "PermissionDenied"),
        (&[][..], "out/x", "PermissionDenied"),
    ] {
        let v = call(
            &t,
            grants,
            serde_json::json!({"op":"text","path":path,"text":"x"}),
        );
        assert_eq!(name(&v), expected, "{path}: {v}");
    }
    assert!(
        std::fs::read_dir(t.path().join("other"))
            .unwrap()
            .next()
            .is_none()
    );
    assert!(!t.path().join("out/x").exists());
}

#[test]
fn a_write_grant_is_not_a_read_grant() {
    let t = write_tool();
    t.file("out/note.txt", "secret");
    let read = serde_json::json!({"op":"read","path":"out/note.txt"});
    assert_eq!(
        name(&call(&t, &["--allow-write=./out"], read.clone())),
        "PermissionDenied"
    );
    assert_eq!(
        call(&t, &["--allow-write=./out", "--allow-read=./out"], read),
        "secret"
    );
}

#[test]
fn single_file_grants_allow_only_replacing_that_file() {
    let t = write_tool();
    t.file("out/state.json", "{}");
    let g = ["--allow-write=./out/state.json"];
    let o = serde_json::json!({"op":"text","path":"out/state.json","text":"[]","mode":"overwrite"});
    assert_eq!(call(&t, &g, o), "ok");
    assert_eq!(
        std::fs::read_to_string(t.path().join("out/state.json")).unwrap(),
        "[]"
    );
    let c = serde_json::json!({"op":"text","path":"out/other.json","text":"x"});
    assert_eq!(name(&call(&t, &g, c)), "PermissionDenied");
    let m = serde_json::json!({"op":"mkdir","path":"out/state.json","recursive":true});
    assert_eq!(name(&call(&t, &g, m)), "PermissionDenied");
}
