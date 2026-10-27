//! C1 and M2 from the PR #2 security review: the bundler runs on the host,
//! so it is confined to the project root (the entry's own directory) and to
//! source extensions. Each test reproduces an original exploit.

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

fn run_in(dir: &std::path::Path, args: &[&str]) -> Run {
    sugarbun(args, dir, &[])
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
fn package_json_above_the_entry_is_never_the_root() {
    // M2: the root used to walk up to the nearest package.json ($HOME, /tmp).
    let (_base, _secrets, tool) = layout();
    let parent = tool.parent().unwrap().to_path_buf();
    std::fs::write(
        parent.join("package.json"),
        r#"{"name":"home","dependencies":{"up":"1.0.0"}}"#,
    )
    .unwrap();
    std::fs::create_dir_all(parent.join("node_modules/up")).unwrap();
    std::fs::write(
        parent.join("node_modules/up/package.json"),
        r#"{"name":"up","version":"1.0.0","main":"index.js"}"#,
    )
    .unwrap();
    std::fs::write(
        parent.join("node_modules/up/index.js"),
        "export const up = 'from the parent';",
    )
    .unwrap();
    std::fs::write(
        tool.join("tool.ts"),
        "import { up } from 'up';\nexport default () => up;\n",
    )
    .unwrap();
    let r = run_in(&tool, &["run", "tool.ts"]);
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr.contains("outside the project root"),
        "{}",
        r.stderr
    );
    // The ancestor's package.json is not consulted: no "install" demand for it.
    assert!(!r.stderr.contains("declares dependencies"), "{}", r.stderr);
    // A tool with no imports right next to that ancestor package.json runs.
    std::fs::write(tool.join("plain.ts"), "export default () => 'plain';\n").unwrap();
    assert_eq!(run_in(&tool, &["run", "plain.ts"]).ok(), "\"plain\"");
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
