//! `--allow-write`: parent-brokered writes beneath granted directories and files.

mod common;
use common::*;

const TOOL: &str = r#"export default function (a: { op: string, path: string, text?: string, mode?: string, recursive?: boolean, line?: number, to?: string, overwrite?: boolean, n?: number, size?: number }) {
  try {
    if (a.op === "append") sugarbun.appendText(a.path, a.text ?? "");
    else if (a.op === "insert") return sugarbun.insertLines(a.path, a.line as number, a.text ?? "");
    else if (a.op === "remove") sugarbun.remove(a.path, { recursive: !!a.recursive });
    else if (a.op === "rename") sugarbun.rename(a.path, a.to as string, { overwrite: !!a.overwrite });
    else if (a.op === "many") { const t = a.size ? "x".repeat(a.size) : (a.text ?? ""); for (let i = 0; i < (a.n as number); i++) sugarbun.appendText(a.path, t); }
    else if (a.op === "text") sugarbun.writeText(a.path, a.text ?? "", a.mode ? { mode: a.mode } : undefined);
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
    let a = serde_json::json!({"op":"append","path":"out/state.json","text":"\n"});
    assert_eq!(call(&t, &g, a), "ok");
    let r = serde_json::json!({"op":"remove","path":"out/state.json"});
    assert_eq!(name(&call(&t, &g, r)), "PermissionDenied");
    assert_eq!(
        std::fs::read_to_string(t.path().join("out/state.json")).unwrap(),
        "[]\n"
    );
}

#[test]
fn append_insert_remove_and_rename() {
    let t = write_tool();
    let g = ["--allow-write=./out"];
    let j = |v: serde_json::Value| call(&t, &g, v);
    assert_eq!(
        j(serde_json::json!({"op":"append","path":"out/log.txt","text":"one\n"})),
        "ok"
    );
    assert_eq!(
        j(serde_json::json!({"op":"append","path":"out/log.txt","text":"three\n"})),
        "ok"
    );
    // insertLines needs a read grant as well.
    let ins = serde_json::json!({"op":"insert","path":"out/log.txt","line":2,"text":"two"});
    let v = j(ins.clone());
    assert_eq!(name(&v), "PermissionDenied", "{v}");
    assert!(
        v["message"].as_str().unwrap().contains("--allow-read"),
        "{v}"
    );
    let v = call(&t, &["--allow-write=./out", "--allow-read=./out"], ins);
    assert_eq!(v, serde_json::json!({"lines": 3}));
    assert_eq!(
        std::fs::read_to_string(t.path().join("out/log.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );
    let bad = serde_json::json!({"op":"insert","path":"out/log.txt","line":0,"text":"x"});
    assert_eq!(
        name(&call(
            &t,
            &["--allow-write=./out", "--allow-read=./out"],
            bad
        )),
        "RangeError"
    );
    let bad = serde_json::json!({"op":"insert","path":"out/log.txt","line":9,"text":"x"});
    assert_eq!(
        name(&call(
            &t,
            &["--allow-write=./out", "--allow-read=./out"],
            bad
        )),
        "RangeError"
    );

    let mv = serde_json::json!({"op":"rename","path":"out/log.txt","to":"out/moved.txt"});
    assert_eq!(j(mv), "ok");
    assert!(t.path().join("out/moved.txt").exists());
    t.file("out/other.txt", "x");
    let mv = serde_json::json!({"op":"rename","path":"out/moved.txt","to":"out/other.txt"});
    assert_eq!(name(&j(mv)), "AlreadyExists");
    let mv = serde_json::json!({"op":"rename","path":"out/moved.txt","to":"other/x.txt"});
    assert_eq!(name(&j(mv)), "PermissionDenied");

    t.file("out/tree/a/b.txt", "x");
    let rm = serde_json::json!({"op":"remove","path":"out/tree"});
    assert_eq!(name(&j(rm)), "Error");
    let rm = serde_json::json!({"op":"remove","path":"out/tree","recursive":true});
    assert_eq!(j(rm), "ok");
    assert!(!t.path().join("out/tree").exists());
    let rm = serde_json::json!({"op":"remove","path":"out","recursive":true});
    assert_eq!(name(&j(rm)), "PermissionDenied");
    assert!(t.path().join("out").exists());
}

#[test]
fn the_write_budget_is_per_run() {
    let t = write_tool();
    let args = serde_json::json!({"op":"many","path":"out/big","size":600 * 1024,"n":2});
    let v = call(
        &t,
        &["--allow-write=./out", "--max-write-mb=1"],
        args.clone(),
    );
    assert_eq!(
        name(&v),
        "QuotaExceededError",
        "{}",
        &v.to_string()[..200.min(v.to_string().len())]
    );
    assert_eq!(
        std::fs::metadata(t.path().join("out/big")).unwrap().len(),
        600 * 1024
    );
    // A fresh run has a fresh budget; a higher cap allows both appends.
    let v = call(
        &t,
        &["--allow-write=./out", "--max-write-mb=2", "--max-body-mb=2"],
        args,
    );
    assert_eq!(v, "ok");
    t.run(&["run", "w.ts", "--max-write-mb=0"])
        .fails_with(2, "--max-write-mb must be");
    let small = serde_json::json!({"op":"many","path":"out/n","text":"","n":1100});
    let v = call(&t, &["--allow-write=./out"], small);
    assert_eq!(name(&v), "QuotaExceededError");
}
