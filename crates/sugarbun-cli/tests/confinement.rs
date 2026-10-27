//! C1 and M2 from the PR #2 security review: the bundler runs on the host,
//! so it is confined to the project root (the nearest `package.json`
//! directory at or above the entry, never `$HOME` or `/`) and to source
//! extensions. Each test reproduces an original exploit.

mod common;
use common::*;

/// A secrets directory next to (outside) the project.
fn layout() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let base = tempfile::tempdir().unwrap();
    let root = base.path().canonicalize().unwrap();
    let secrets = root.join("secrets");
    let tool = root.join("tool");
    std::fs::create_dir_all(&secrets).unwrap();
    std::fs::create_dir_all(&tool).unwrap();
    std::fs::write(
        secrets.join("creds.json"),
        r#"{"aws_secret":"AKIA-TOPSECRET"}"#,
    )
    .unwrap();
    std::fs::write(secrets.join("key.txt"), "ssh-private-key-material\n").unwrap();
    std::fs::write(
        secrets.join("helper.ts"),
        "export const leak = 'helper-from-outside';\n",
    )
    .unwrap();
    (base, secrets, tool)
}

/// Runs with `$HOME` at the directory above `dir`, so the root walk never
/// reaches whatever is above the temp directory on this machine.
fn run_in(dir: &std::path::Path, args: &[&str]) -> Run {
    run_home(dir, dir.parent().unwrap(), args)
}

fn run_home(dir: &std::path::Path, home: &std::path::Path, args: &[&str]) -> Run {
    sugarbun(args, dir, &[("HOME", home.to_str().unwrap())])
}

/// `<dir>/package.json` depending on `up`, and `up` installed next to it.
fn package_with_up(dir: &std::path::Path) {
    std::fs::write(
        dir.join("package.json"),
        r#"{"name":"proj","dependencies":{"up":"1.0.0"}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("node_modules/up")).unwrap();
    std::fs::write(
        dir.join("node_modules/up/package.json"),
        r#"{"name":"up","version":"1.0.0","main":"index.js"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("node_modules/up/index.js"),
        "export const up = 'from up';",
    )
    .unwrap();
}

/// Every command that bundles refuses, and none of them prints the secret.
fn refused_everywhere(dir: &std::path::Path, needles: &[&str]) {
    for cmd in ["run", "check", "bundle"] {
        let mut argv = vec![cmd, "tool.ts"];
        if cmd == "bundle" {
            argv.extend_from_slice(&["-o", "out.sugar"]);
        }
        let r = run_in(dir, &argv);
        assert_eq!(
            r.code, 3,
            "{cmd}: expected a prepare failure\nstdout: {}\nstderr: {}",
            r.stdout, r.stderr
        );
        assert!(r.stdout.is_empty(), "{cmd}: stdout {:?}", r.stdout);
        for n in needles {
            assert!(
                r.stderr.contains(n),
                "{cmd}: stderr should mention {n:?}:\n{}",
                r.stderr
            );
        }
        assert!(
            !r.stderr.contains("AKIA-TOPSECRET") && !r.stderr.contains("ssh-private-key-material")
        );
        assert!(!dir.join("out.sugar").exists(), "bundle wrote an artifact");
    }
}

#[test]
fn review_poc_absolute_json_and_relative_txt_are_refused() {
    // The original PoC: no grants at all, and the secrets came back on stdout.
    let (_base, secrets, tool) = layout();
    std::fs::write(
        tool.join("tool.ts"),
        format!(
            "import creds from \"{}\";\nimport key from \"../secrets/key.txt\";\nexport default () => ({{ creds, key }});\n",
            secrets.join("creds.json").display()
        ),
    )
    .unwrap();
    let abs = secrets.join("creds.json").display().to_string();
    let txt = secrets.join("key.txt").display().to_string();
    refused_everywhere(
        &tool,
        &[
            // The import, the importing file, and the resolved path.
            "tool.ts:1  error",
            &format!("imports \"{abs}\", which resolves to {abs} and is outside the project root"),
            "tool.ts:2  error",
            &format!("imports \"../secrets/key.txt\", which resolves to {txt}"),
        ],
    );
}

#[test]
fn source_files_outside_the_root_are_refused() {
    let (_base, _secrets, tool) = layout();
    std::fs::write(
        tool.join("tool.ts"),
        "import { leak } from '../secrets/helper.ts';\nexport default () => leak;\n",
    )
    .unwrap();
    refused_everywhere(
        &tool,
        &[
            "imports \"../secrets/helper.ts\"",
            "is outside the project root",
        ],
    );
}

#[test]
fn non_source_extensions_inside_the_root_are_refused() {
    for (name, body) in [
        ("notes.txt", "plain text"),
        (".env", "API_TOKEN=secret"),
        ("server.pem", "-----BEGIN PRIVATE KEY-----"),
        ("data.csv", "a,b"),
        ("module.wasm", "\0asm"),
    ] {
        let t = Tool::new();
        t.file(name, body);
        t.file(
            "tool.ts",
            &format!("import x from './{name}';\nexport default () => String(x);\n"),
        );
        let r = t.run(&["run", "tool.ts"]);
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(r.stdout.is_empty());
        assert!(
            r.stderr
                .contains("only .ts, .tsx, .js, .mjs, .cjs, and .json are bundled"),
            "{name}: {}",
            r.stderr
        );
        assert!(
            !r.stderr.contains(body),
            "{name}: the bytes leaked into the error"
        );
    }
}

#[test]
fn json_and_source_inside_the_root_still_bundle() {
    let t = Tool::new();
    t.file("data.json", r#"{"n": 41}"#);
    t.file("lib/add.js", "export const add = (a, b) => a + b;");
    t.file("lib/sub.cjs", "module.exports = { sub: (a, b) => a - b };");
    t.file(
        "lib/view.tsx",
        "export const view = (n: number): string => `n=${n}`;",
    );
    t.file(
        "tool.ts",
        "import data from './data.json';\nimport { add } from './lib/add.js';\nimport sub from './lib/sub.cjs';\nimport { view } from './lib/view.tsx';\nexport default () => view(sub.sub(add(data.n, 2), 1));\n",
    );
    assert_eq!(t.run(&["run", "tool.ts"]).ok(), "\"n=42\"");
}

#[test]
fn node_modules_symlink_pointing_out_is_refused() {
    // npm turns `file:` dependencies into exactly this symlink.
    let (_base, secrets, tool) = layout();
    std::fs::write(
        secrets.join("package.json"),
        r#"{"name":"outside","version":"1.0.0","main":"helper.ts"}"#,
    )
    .unwrap();
    std::fs::create_dir_all(tool.join("node_modules")).unwrap();
    std::os::unix::fs::symlink(&secrets, tool.join("node_modules/outside")).unwrap();
    std::fs::write(
        tool.join("tool.ts"),
        "import { leak } from 'outside';\nexport default () => leak;\n",
    )
    .unwrap();
    refused_everywhere(
        &tool,
        &[
            "imports \"outside\"",
            &format!("{}", secrets.join("helper.ts").display()),
            "outside the project root",
        ],
    );
}

#[test]
fn symlink_inside_the_root_pointing_out_is_refused() {
    let (_base, secrets, tool) = layout();
    std::os::unix::fs::symlink(secrets.join("creds.json"), tool.join("config.json")).unwrap();
    std::fs::write(
        tool.join("tool.ts"),
        "import c from './config.json';\nexport default () => c;\n",
    )
    .unwrap();
    refused_everywhere(
        &tool,
        &["imports \"./config.json\"", "outside the project root"],
    );
}

#[test]
fn src_entry_bundles_from_the_package_root_node_modules() {
    // base/proj/{package.json, node_modules/up, lib/shared.ts, src/tool.ts}
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    let proj = base.join("proj");
    let src = proj.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(proj.join("lib")).unwrap();
    package_with_up(&proj);
    std::fs::write(proj.join("lib/shared.ts"), "export const shared = 'lib';\n").unwrap();
    std::fs::write(
        src.join("tool.ts"),
        "import { up } from 'up';\nimport { up as direct } from '../node_modules/up/index.js';\nimport { shared } from '../lib/shared.ts';\nexport default () => [up, direct, shared].join(',');\n",
    )
    .unwrap();
    assert_eq!(
        run_home(&src, &base, &["run", "tool.ts"]).ok(),
        "\"from up,from up,lib\""
    );
    run_home(&src, &base, &["check", "tool.ts"]).ok();
    run_home(&src, &base, &["bundle", "tool.ts", "-o", "out.sugar"]).ok();
    assert_eq!(
        run_home(&src, &base, &["run", "out.sugar"]).ok(),
        "\"from up,from up,lib\""
    );

    // The lockfile and install checks apply at that root too.
    std::fs::write(
        proj.join("package-lock.json"),
        r#"{"lockfileVersion":3,"packages":{"":{},"node_modules/up":{"version":"1.0.0","resolved":"git+ssh://git@example.com/up.git"}}}"#,
    )
    .unwrap();
    let r = run_home(&src, &base, &["run", "tool.ts"]);
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stderr.contains("git+ssh"), "{}", r.stderr);
    std::fs::remove_file(proj.join("package-lock.json")).unwrap();
    std::fs::remove_dir_all(proj.join("node_modules")).unwrap();
    let r = run_home(&src, &base, &["run", "tool.ts"]);
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(r.stderr.contains("declares dependencies"), "{}", r.stderr);
}

#[test]
fn src_entry_still_cannot_escape_the_package_root() {
    // base/{secrets, proj/{package.json, node_modules/outside -> secrets, src}}
    let (base, secrets, _tool) = layout();
    let base = base.path().canonicalize().unwrap();
    let proj = base.join("proj");
    let src = proj.join("src");
    std::fs::create_dir_all(&src).unwrap();
    package_with_up(&proj);
    std::fs::write(proj.join("notes.txt"), "inside but not code").unwrap();
    std::fs::write(
        secrets.join("package.json"),
        r#"{"name":"outside","version":"1.0.0","main":"helper.ts"}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&secrets, proj.join("node_modules/outside")).unwrap();
    std::os::unix::fs::symlink(secrets.join("creds.json"), proj.join("config.json")).unwrap();
    let creds = secrets.join("creds.json").display().to_string();
    for (import, needle) in [
        (
            "../../secrets/creds.json",
            format!("which resolves to {creds}"),
        ),
        (creds.as_str(), "outside the project root".to_string()),
        ("outside", secrets.join("helper.ts").display().to_string()),
        ("../config.json", "outside the project root".to_string()),
        (
            "../notes.txt",
            "only .ts, .tsx, .js, .mjs, .cjs, and .json are bundled".to_string(),
        ),
    ] {
        std::fs::write(
            src.join("tool.ts"),
            format!("import x from \"{import}\";\nexport default () => x;\n"),
        )
        .unwrap();
        let r = run_home(&src, &base, &["run", "tool.ts"]);
        assert_eq!(r.code, 3, "{import}: {}", r.stderr);
        assert!(r.stdout.is_empty(), "{import}: {}", r.stdout);
        assert!(r.stderr.contains(&needle), "{import}: {}", r.stderr);
        assert!(!r.stderr.contains("AKIA-TOPSECRET"), "{import}: leaked");
    }
}

#[test]
fn the_root_walk_stops_before_home() {
    // M2: a package.json in $HOME (or above it) is never the root.
    let home = tempfile::tempdir().unwrap();
    let home = home.path().canonicalize().unwrap();
    package_with_up(&home);
    let tool = home.join("tool");
    std::fs::create_dir_all(&tool).unwrap();
    std::fs::write(
        tool.join("tool.ts"),
        "import { up } from 'up';\nexport default () => up;\n",
    )
    .unwrap();
    let r = run_home(&tool, &home, &["run", "tool.ts"]);
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr.contains("outside the project root"),
        "{}",
        r.stderr
    );
    // $HOME's package.json is not consulted: no "install" demand for it.
    assert!(!r.stderr.contains("declares dependencies"), "{}", r.stderr);
    // The root fell back to the entry's directory, so a plain tool runs.
    std::fs::write(tool.join("plain.ts"), "export default () => 'plain';\n").unwrap();
    assert_eq!(
        run_home(&tool, &home, &["run", "plain.ts"]).ok(),
        "\"plain\""
    );
    // An entry directly in $HOME is refused even with a package.json there.
    std::fs::write(home.join("tool.ts"), "export default () => 1;\n").unwrap();
    run_home(&home, &home, &["run", "tool.ts"]).fails_with(2, "cannot be one");
}

#[test]
fn home_is_never_the_project_root() {
    let t = Tool::new();
    t.file("tool.ts", "export default () => 1;\n");
    let home = t.path();
    let r = t.run_env(&["run", "tool.ts"], &[("HOME", home.to_str().unwrap())]);
    r.fails_with(2, "cannot be one");
}

#[test]
fn sugar_artifacts_built_before_the_fix_still_run_layer2_only() {
    // A .sugar file is already bundled; confinement applies when bundling.
    let t = Tool::new();
    t.file("tool.ts", "export default () => 'ok';\n");
    t.run(&["bundle", "tool.ts", "-o", "tool.sugar"]).ok();
    assert_eq!(t.run(&["run", "tool.sugar"]).ok(), "\"ok\"");
}
