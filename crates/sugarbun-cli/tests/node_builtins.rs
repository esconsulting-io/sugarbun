//! Node built-ins are refused before the worker starts: layer 1 (resolve
//! hook) while bundling and layer 2 (SWC) on every script, `.sugar` included.

mod common;
use common::*;

fn fails_check(t: &Tool, file: &str, needle: &str) {
    for cmd in ["run", "check", "bundle"] {
        let mut argv = vec![cmd, file];
        if cmd == "bundle" {
            argv.extend_from_slice(&["-o", "out.sugar"]);
        }
        let r = t.run(&argv);
        r.fails_with(3, needle);
        if cmd == "bundle" {
            assert!(
                !t.path().join("out.sugar").exists(),
                "bundle wrote a file despite errors"
            );
        }
    }
}

#[test]
fn layer1_node_imports_in_the_tool() {
    let t = Tool::new();
    for (i, spec) in [
        "node:fs",
        "fs",
        "fs/promises",
        "node:crypto",
        "crypto",
        "child_process",
        "node:sqlite",
    ]
    .iter()
    .enumerate()
    {
        let name = format!("t{i}.ts");
        t.file(
            &name,
            &format!("import * as m from \"{spec}\";\nexport default () => typeof m;\n"),
        );
        fails_check(&t, &name, &format!("imports {spec}"));
    }
}

#[test]
fn layer1_require_and_dynamic_import() {
    let t = Tool::new();
    t.file(
        "r.cjs",
        "const fs = require('fs');\nmodule.exports = { default: () => 1 };\n",
    );
    fails_check(&t, "r.cjs", "imports fs");
    t.file(
        "d.ts",
        "export default async () => (await import('node:os')).platform();\n",
    );
    fails_check(&t, "d.ts", "imports node:os");
}

#[test]
fn layer1_rejects_url_jsr_and_npm_specifiers() {
    let t = Tool::new();
    t.file(
        "u.ts",
        "import x from 'https://esm.sh/lodash';\nexport default () => x;\n",
    );
    fails_check(&t, "u.ts", "URL imports are not supported");
    t.file(
        "j.ts",
        "import x from 'jsr:@std/path';\nexport default () => x;\n",
    );
    fails_check(&t, "j.ts", "jsr: specifiers are not supported");
    t.file(
        "n.ts",
        "import x from 'npm:lodash';\nexport default () => x;\n",
    );
    fails_check(&t, "n.ts", "npm: specifiers are not supported");
}

#[test]
fn layer2_unbound_globals() {
    let t = Tool::new();
    for (i, (body, name)) in [
        ("export default () => process.env.HOME", "process"),
        ("export default () => Buffer.from('x')", "Buffer"),
        ("export default () => __dirname", "__dirname"),
        ("export default () => __filename", "__filename"),
        ("export default () => global", "global"),
        (
            "export default () => setImmediate(() => {})",
            "setImmediate",
        ),
    ]
    .iter()
    .enumerate()
    {
        let f = format!("g{i}.ts");
        t.file(&f, body);
        fails_check(&t, &f, &format!("unbound Node global \"{name}\""));
    }
}

#[test]
fn layer2_points_at_the_original_file() {
    let t = Tool::new();
    t.file("src/tool.ts", "const x: number = 1;\nexport default function () {\n  return process.env.NODE_ENV + x;\n}\n");
    let r = t.run(&["check", "src/tool.ts"]);
    r.fails_with(3, "tool.ts:3  error");
    assert!(r.stderr.contains("unbound Node global \"process\""));
    assert!(
        r.stderr.contains("return process.env.NODE_ENV + x;"),
        "{}",
        r.stderr
    );
}

#[test]
fn guarded_rest_of_the_expression_warns_and_runs() {
    let t = Tool::new();
    t.file(
        "g.js",
        "export default () => [typeof process !== 'undefined' && process.env.HOME, typeof Buffer === 'function' ? Buffer.from('x') : 'no Buffer'];\n",
    );
    let r = t.run(&["run", "g.js"]);
    assert_eq!(r.ok(), r#"[false,"no Buffer"]"#);
    assert!(
        r.stderr.contains("guarded use of \"process\""),
        "{}",
        r.stderr
    );
    // The same use without the guard is still an error.
    t.file(
        "u.js",
        "export default () => process.env.HOME && typeof process;\n",
    );
    t.run(&["run", "u.js"])
        .fails_with(3, "unbound Node global \"process\"");
}

#[test]
fn guarded_checks_warn_and_run() {
    let t = Tool::new();
    t.file("iso.js", "export default () => typeof process !== 'undefined' ? 'node' : globalThis.process?.version ?? 'not node';\n");
    let r = t.run(&["run", "iso.js"]);
    assert_eq!(r.ok(), "\"not node\"");
    assert!(
        r.stderr.contains("warning  guarded check `typeof process`"),
        "{}",
        r.stderr
    );
}

#[test]
fn bound_names_are_not_node_globals() {
    let t = Tool::new();
    t.file("b.ts", "const process = { env: { X: 'mine' } };\nfunction f(Buffer: number) { return Buffer + 1; }\nexport default () => [process.env.X, f(1)];\n");
    assert_eq!(t.run(&["run", "b.ts"]).ok(), r#"["mine",2]"#);
}

#[test]
fn runtime_computed_lookup_still_finds_nothing() {
    let t = Tool::new();
    t.file(
        "c.js",
        "export default () => { const p = globalThis['pro' + 'cess']; return p.env; }",
    );
    t.run(&["run", "c.js"]).fails_with(1, "TypeError");
}

#[test]
fn sugar_files_get_layer2() {
    let t = Tool::new();
    let code = "globalThis.__sugarbun_entry = (async function () { \"use strict\";\nfunction f() { return process.env; }\nreturn { default: f };\n})();\n";
    let sugar = serde_json::json!({ "format": 1, "sugarbun": "0.0.0", "engine_target": "javascriptcore", "code": code, "source_map": {} });
    t.file("bad.sugar", &sugar.to_string());
    t.run(&["run", "bad.sugar"])
        .fails_with(3, "unbound Node global \"process\"");
    t.run(&["check", "bad.sugar"])
        .fails_with(3, "unbound Node global \"process\"");
}

#[test]
fn sugar_unknown_format_is_refused() {
    let t = Tool::new();
    t.file("new.sugar", r#"{"format":2,"sugarbun":"9.9.9","engine_target":"javascriptcore","code":"","source_map":{}}"#);
    t.run(&["run", "new.sugar"])
        .fails_with(3, ".sugar format 2");
    t.file("junk.sugar", "not json");
    t.run(&["run", "junk.sugar"])
        .fails_with(3, "not a .sugar file");
}

#[test]
fn npm_pure_package_works() {
    let t = fixture("npm-ok");
    let r = sugarbun(&["run", "tool.ts"], &t, &[]);
    assert_eq!(r.ok(), "\"hello-sugarbun\"");
}

#[test]
fn npm_package_importing_node_fs_names_package_and_file() {
    let r = sugarbun(&["run", "tool.ts"], &fixture("npm-fs"), &[]);
    r.fails_with(
        3,
        "vendor/fs-lib/index.js:1  error  package \"fs-lib\" imports node:fs",
    );
    assert!(r.stderr.contains("import fs from \"node:fs\";"));
}

#[test]
fn npm_cjs_package_requiring_crypto() {
    let r = sugarbun(&["run", "tool.ts"], &fixture("npm-cjs"), &[]);
    r.fails_with(3, "package \"cjs-lib\" imports crypto");
}

#[test]
fn npm_package_touching_process_fails_layer2() {
    let r = sugarbun(&["check", "tool.ts"], &fixture("npm-process"), &[]);
    r.fails_with(3, "vendor/proc-lib/index.js");
    assert!(r.stderr.contains("unbound Node global \"process\""));
}

#[test]
fn npm_guarded_package_warns() {
    let r = sugarbun(&["run", "tool.ts"], &fixture("npm-guarded"), &[]);
    assert_eq!(r.ok(), "\"not node\"");
    assert!(
        r.stderr.contains("vendor/iso-lib/index.js:2  warning"),
        "{}",
        r.stderr
    );
}

#[test]
fn package_json_without_lockfile_fails() {
    let t = Tool::new();
    t.file("package.json", r#"{"name":"nolock","private":true}"#);
    t.file("tool.ts", "export default () => 1");
    t.run(&["run", "tool.ts"]).fails_with(3, "no lockfile");
}

#[test]
fn check_writes_nothing() {
    let t = Tool::new();
    t.file("tool.ts", "export default () => 1");
    let before: Vec<_> = std::fs::read_dir(t.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    let r = t.run(&["check", "tool.ts"]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(r.stdout.is_empty());
    let after: Vec<_> = std::fs::read_dir(t.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(before, after);
}

#[test]
fn bundle_then_run_without_node_modules() {
    let src = fixture("npm-ok");
    let t = Tool::new();
    for f in ["package.json", "package-lock.json", "tool.ts"] {
        std::fs::copy(src.join(f), t.path().join(f)).unwrap();
    }
    copy_dir(&src.join("vendor"), &t.path().join("vendor"));
    let b = t.run(&["bundle", "tool.ts", "-o", "tool.sugar"]);
    let printed = b.ok().split_whitespace().next().unwrap().to_string();
    let bytes = std::fs::read(t.path().join("tool.sugar")).unwrap();
    let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(v["format"], 1);
    assert_eq!(v["engine_target"], "javascriptcore");
    assert!(v["code"].as_str().unwrap().contains("slug"));
    assert!(
        v.get("hash").is_none(),
        "the hash is not a field of the file"
    );
    let digest = std::process::Command::new("shasum")
        .args(["-a", "256"])
        .arg(t.path().join("tool.sugar"))
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&digest.stdout).starts_with(&printed),
        "printed hash is the file's SHA-256"
    );

    std::fs::remove_dir_all(t.path().join("node_modules")).unwrap();
    std::fs::remove_dir_all(t.path().join("vendor")).unwrap();
    std::fs::remove_file(t.path().join("package-lock.json")).unwrap();
    let r = t.run(&["run", "tool.sugar"]);
    assert_eq!(r.ok(), "\"hello-sugarbun\"");
    assert!(
        !t.path().join("node_modules").exists(),
        "a .sugar run must not install"
    );
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            std::fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

/// Copy a fixture into a temp dir so `npm ci` never writes into the repo.
fn fixture_copy(name: &str) -> Tool {
    let t = Tool::new();
    let src = fixture(name);
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let p = e.path();
        if e.file_name() == "node_modules" {
            continue;
        }
        if p.is_dir() {
            copy_dir(&p, &t.path().join(e.file_name()));
        } else {
            std::fs::copy(&p, t.path().join(e.file_name())).unwrap();
        }
    }
    t
}

#[test]
fn npm_ci_never_runs_install_scripts() {
    let t = fixture_copy("npm-scripts");
    let r = t.run(&["run", "tool.ts"]);
    assert_eq!(r.ok(), "\"no scripts ran\"");
    assert!(t.path().join("node_modules/scripty").exists(), "npm ci ran");
    for marker in ["ran-preinstall", "ran-postinstall", "ran-dep-install"] {
        assert!(
            !t.path().join(marker).exists(),
            "{marker}: an install script ran"
        );
    }
}

#[test]
fn installed_builtin_named_packages_are_bundled() {
    let t = fixture_copy("npm-builtin-named");
    assert_eq!(
        t.run(&["run", "tool.ts"]).ok(),
        r#"{"got":"fired","hex":"6869"}"#
    );
    // node: specifiers stay refused even with a package of that name installed.
    t.file(
        "prefixed.ts",
        "import { EventEmitter } from 'node:events';\nexport default () => typeof EventEmitter;\n",
    );
    t.run(&["run", "prefixed.ts"])
        .fails_with(3, "imports node:events");
    // So do builtins with no package installed.
    t.file(
        "other.ts",
        "import { format } from 'util';\nexport default () => format('x');\n",
    );
    t.run(&["run", "other.ts"]).fails_with(
        3,
        "imports util (a Node built-in; install the npm package of that name to use it)",
    );
}

#[test]
fn uninstalled_builtin_named_import_is_refused() {
    let t = Tool::new();
    t.file(
        "e.ts",
        "import { EventEmitter } from 'events';\nexport default () => typeof EventEmitter;\n",
    );
    t.run(&["run", "e.ts"])
        .fails_with(3, "imports events (a Node built-in");
}

#[test]
fn guarded_lodash_style_global_is_a_warning() {
    let t = fixture_copy("npm-lodash-guard");
    let r = t.run(&["run", "tool.ts"]);
    assert_eq!(r.ok(), "true");
    assert!(
        r.stderr.contains("warning  guarded use of \"global\""),
        "{}",
        r.stderr
    );
    assert!(!r.stderr.contains("error"), "{}", r.stderr);
}
