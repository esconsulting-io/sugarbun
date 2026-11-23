//! Directory grants: `--allow-read` lists and reads a whole tree,
//! `--allow-write` creates, writes, and removes under one, and the
//! Deno-shaped async file API on `sugarbun`.

mod common;
use common::*;

/// tree/{a.txt, sub/b.md, sub/deep/c.txt, link -> ../secret.txt, up -> ..},
/// secret.txt, out/ (empty).
fn tree_tool() -> Tool {
    let t = Tool::new();
    t.file("tree/a.txt", "alpha");
    t.file("tree/sub/b.md", "bravo");
    t.file("tree/sub/deep/c.txt", "charlie");
    t.file("secret.txt", "secret");
    std::fs::create_dir(t.path().join("out")).unwrap();
    std::os::unix::fs::symlink(t.path().join("secret.txt"), t.path().join("tree/link")).unwrap();
    std::os::unix::fs::symlink(t.path(), t.path().join("tree/up")).unwrap();
    // Runs `op` (an async function body) and returns its value or the error name.
    t.file(
        "op.ts",
        r#"export default async function (a: { op: string }) {
  try {
    return await (new Function("return (async () => {" + a.op + "})()"))();
  } catch (e) { return { error: e.name, message: e.message }; }
}"#,
    );
    t
}

fn op(t: &Tool, body: &str, grants: &[&str]) -> serde_json::Value {
    let args = serde_json::json!({ "op": body }).to_string();
    let mut argv = vec!["run", "op.ts", "--args", &args];
    argv.extend_from_slice(grants);
    t.run(&argv).json()
}

#[test]
fn walk_reads_every_file_in_the_tree() {
    let t = tree_tool();
    let v = op(
        &t,
        r#"const out = {};
           for await (const e of sugarbun.walk("./tree")) {
             out[e.path] = e.isFile ? await sugarbun.readTextFile(e.path) : e.isDirectory ? "dir" : "link";
           }
           return out;"#,
        &["--allow-read=./tree"],
    );
    assert_eq!(
        v,
        serde_json::json!({
            "./tree": "dir",
            "./tree/a.txt": "alpha",
            "./tree/link": "link",
            "./tree/sub": "dir",
            "./tree/sub/b.md": "bravo",
            "./tree/sub/deep": "dir",
            "./tree/sub/deep/c.txt": "charlie",
            "./tree/up": "link",
        })
    );
    // Depth-first, sorted, with the filters.
    let v = op(
        &t,
        r#"const out = [];
           for (const e of sugarbun.walkSync("tree", { includeDirs: false, includeSymlinks: false, exts: ["txt"] })) out.push(e.path);
           for await (const e of sugarbun.walk("tree", { maxDepth: 1 })) out.push(e.name);
           return out;"#,
        &["--allow-read=./tree"],
    );
    assert_eq!(
        v,
        serde_json::json!([
            "tree/a.txt",
            "tree/sub/deep/c.txt",
            "tree",
            "a.txt",
            "link",
            "sub",
            "up"
        ])
    );
}

#[test]
fn read_dir_and_stat() {
    let t = tree_tool();
    let v = op(
        &t,
        r#"const names = [];
           for await (const e of sugarbun.readDir("./tree/sub")) names.push([e.name, e.isFile, e.isDirectory, e.isSymlink]);
           const s = await sugarbun.stat("./tree/sub/b.md");
           const d = sugarbun.statSync("./tree/sub");
           const bytes = Array.from(await sugarbun.readFile("./tree/a.txt"));
           return { names, size: s.size, file: s.isFile, mtime: s.mtime instanceof Date, dir: d.isDirectory, bytes,
                    sync: sugarbun.readDirSync("./tree").length, legacy: sugarbun.readText("./tree/a.txt") };"#,
        &["--allow-read=./tree"],
    );
    assert_eq!(
        v,
        serde_json::json!({
            "names": [["b.md", true, false, false], ["deep", false, true, false]],
            "size": 5, "file": true, "mtime": true, "dir": true,
            "bytes": [97, 108, 112, 104, 97],
            "sync": 4, "legacy": "alpha",
        })
    );
}

#[test]
fn reads_and_listings_outside_the_grant_are_denied() {
    let t = tree_tool();
    for body in [
        r#"return await sugarbun.readTextFile("./tree/link");"#,
        r#"return await sugarbun.readTextFile("./tree/up/secret.txt");"#,
        r#"for await (const e of sugarbun.readDir("./tree/up")) {} return 1;"#,
        r#"for await (const e of sugarbun.readDir(".")) {} return 1;"#,
        r#"return await sugarbun.stat("./secret.txt");"#,
        r#"for await (const e of sugarbun.walk("./")) {} return 1;"#,
    ] {
        let v = op(&t, body, &["--allow-read=./tree"]);
        assert_eq!(v["error"], "PermissionDenied", "{body}: {v}");
    }
    // A walk never descends into a symlinked directory, even inside the grant.
    let v = op(
        &t,
        r#"let n = 0; for await (const e of sugarbun.walk("./tree")) n++; return n;"#,
        &["--allow-read=./tree"],
    );
    assert_eq!(v, 8);
    // No grant, no listing.
    let v = op(&t, r#"return sugarbun.readDirSync("./tree");"#, &[]);
    assert_eq!(v["error"], "PermissionDenied");
}

#[test]
fn write_creates_appends_and_nests() {
    let t = tree_tool();
    let v = op(
        &t,
        r#"await sugarbun.mkdir("./out/x/y", { recursive: true });
           await sugarbun.writeTextFile("./out/x/y/note.txt", "one");
           await sugarbun.writeTextFile("./out/x/y/note.txt", "+two", { append: true });
           sugarbun.writeFileSync("./out/bin", new Uint8Array([0, 1, 255]));
           await sugarbun.writeFile("./out/view", new Uint16Array([0x4142]));
           await sugarbun.mkdir("./out/x", { recursive: true });
           return "ok";"#,
        &["--allow-write=./out"],
    );
    assert_eq!(v, "ok");
    let out = t.path().join("out");
    assert_eq!(
        std::fs::read_to_string(out.join("x/y/note.txt")).unwrap(),
        "one+two"
    );
    assert_eq!(std::fs::read(out.join("bin")).unwrap(), [0, 1, 255]);
    assert_eq!(std::fs::read(out.join("view")).unwrap().len(), 2);
}

#[test]
fn write_does_not_grant_read_and_read_does_not_grant_write() {
    let t = tree_tool();
    t.file("out/existing.txt", "here");
    let v = op(
        &t,
        r#"return await sugarbun.readTextFile("./out/existing.txt");"#,
        &["--allow-write=./out"],
    );
    assert_eq!(v["error"], "PermissionDenied");
    let v = op(
        &t,
        r#"await sugarbun.writeTextFile("./tree/new.txt", "x"); return 1;"#,
        &["--allow-read=./tree"],
    );
    assert_eq!(v["error"], "PermissionDenied");
    assert!(!t.path().join("tree/new.txt").exists());
    // Both together: read back what was written.
    let v = op(
        &t,
        r#"await sugarbun.writeTextFile("./out/r.txt", "round trip");
           return await sugarbun.readTextFile("./out/r.txt");"#,
        &["--allow-write=./out", "--allow-read=./out"],
    );
    assert_eq!(v, "round trip");
}

#[test]
fn writes_outside_the_grant_are_denied() {
    let t = tree_tool();
    std::os::unix::fs::symlink(t.path().join("secret.txt"), t.path().join("out/link")).unwrap();
    std::os::unix::fs::symlink(t.path(), t.path().join("out/up")).unwrap();
    std::os::unix::fs::symlink(t.path().join("gone"), t.path().join("out/dangling")).unwrap();
    for body in [
        r#"await sugarbun.writeTextFile("./out/../escape.txt", "x");"#,
        r#"await sugarbun.writeTextFile("./out/link", "x");"#,
        r#"await sugarbun.writeTextFile("./out/up/escape.txt", "x");"#,
        r#"await sugarbun.writeTextFile("./out/dangling", "x");"#,
        r#"await sugarbun.mkdir("./out/up/newdir", { recursive: true });"#,
        r#"await sugarbun.remove("./out/up/secret.txt");"#,
        r#"await sugarbun.writeTextFile("/tmp/sugarbun-escape.txt", "x");"#,
        r#"await sugarbun.remove("./out");"#,
    ] {
        let v = op(&t, &format!("{body} return 1;"), &["--allow-write=./out"]);
        assert_eq!(v["error"], "PermissionDenied", "{body}: {v}");
    }
    assert_eq!(
        std::fs::read_to_string(t.path().join("secret.txt")).unwrap(),
        "secret"
    );
    assert!(!t.path().join("escape.txt").exists());
    assert!(!t.path().join("gone").exists());
    assert!(!t.path().join("newdir").exists());
    assert!(t.path().join("out").is_dir());
}

#[test]
fn remove_and_error_names() {
    let t = tree_tool();
    t.file("out/a/b/c.txt", "c");
    t.file("out/keep.txt", "k");
    std::os::unix::fs::symlink(t.path().join("secret.txt"), t.path().join("out/link")).unwrap();
    let v = op(
        &t,
        r#"const errs = [];
           for (const f of [
             () => sugarbun.remove("./out/a"),
             () => sugarbun.mkdir("./out/p/q"),
             () => sugarbun.mkdir("./out/a"),
             () => sugarbun.writeTextFile("./out/keep.txt", "x", { createNew: true }),
             () => sugarbun.writeTextFile("./out/new.txt", "x", { create: false }),
             () => sugarbun.writeTextFile("./out/none/x.txt", "x"),
             () => sugarbun.remove("./out/nope"),
             () => sugarbun.writeFile("./out/s", "not bytes"),
           ]) {
             try { await f(); errs.push("ok"); } catch (e) { errs.push(e.name); }
           }
           // The link goes, its target stays.
           await sugarbun.remove("./out/link");
           await sugarbun.remove("./out/a", { recursive: true });
           await sugarbun.remove("./out/keep.txt");
           return errs;"#,
        &["--allow-write=./out"],
    );
    assert_eq!(
        v,
        serde_json::json!([
            "DirectoryNotEmpty",
            "NotFound",
            "AlreadyExists",
            "AlreadyExists",
            "NotFound",
            "NotFound",
            "NotFound",
            "TypeError"
        ])
    );
    let left: Vec<_> = std::fs::read_dir(t.path().join("out")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
    assert!(t.path().join("secret.txt").exists());
}

#[test]
fn async_failures_reject_instead_of_throwing() {
    let t = tree_tool();
    let v = op(
        &t,
        r#"const p = sugarbun.readTextFile("./secret.txt");
           const q = sugarbun.writeTextFile("./out/x", "x");
           const it = sugarbun.readDir("./nope")[Symbol.asyncIterator]();
           const names = [];
           for (const x of [p, q, it.next()]) { try { await x; names.push("ok"); } catch (e) { names.push(e.name); } }
           return names;"#,
        &[],
    );
    assert_eq!(
        v,
        serde_json::json!(["PermissionDenied", "PermissionDenied", "PermissionDenied"])
    );
}

#[test]
fn write_grant_flag_shape() {
    let t = tree_tool();
    t.run(&["run", "op.ts", "--allow-write"])
        .fails_with(2, "a bare --allow-write grants nothing");
    t.run(&["run", "op.ts", "--allow-write=./does-not-exist"])
        .fails_with(2, "does-not-exist");
    t.run(&["run", "op.ts", "--allow-write=./secret.txt"])
        .fails_with(2, "not a directory");
    t.run(&["bundle", "op.ts", "-o", "op.sugar", "--allow-write=./out"])
        .fails_with(2, "does not apply");
    // Comma lists and repeats, as with the other grants.
    std::fs::create_dir(t.path().join("out2")).unwrap();
    let v = op(
        &t,
        r#"await sugarbun.writeTextFile("./out/1", "1"); await sugarbun.writeTextFile("./out2/2", "2"); return 1;"#,
        &["--allow-write=./out,./out2"],
    );
    assert_eq!(v, 1);
}
