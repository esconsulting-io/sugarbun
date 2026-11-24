//! The Pyodide example (`examples/pyodide`): the `pyodide` npm package
//! bundled as is, loading CPython's WebAssembly build and pandas from the
//! Pyodide CDN. The offline tests check the bundle; the live one runs the
//! pandas time series walkthrough unless `SKIP_NETWORK_TESTS` is set.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use common::*;

fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/pyodide")
}

/// `npm ci` once per test process: a second one would delete `node_modules`
/// while another test bundles from it.
fn npm_ci() -> PathBuf {
    static ONCE: Once = Once::new();
    let dir = example_dir();
    ONCE.call_once(|| {
        let out = Command::new(std::env::var_os("SUGARBUN_NPM").unwrap_or_else(|| "npm".into()))
            .args(["ci", "--ignore-scripts", "--no-audit", "--no-fund"])
            .current_dir(&dir)
            .output()
            .expect("npm on PATH");
        assert!(
            out.status.success(),
            "npm ci in {} failed:\n{}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
    });
    dir
}

#[test]
fn check_passes_and_the_node_paths_are_warnings() {
    let dir = npm_ci();
    let r = sugarbun(&["check", "pyodide.ts"], &dir, &[]);
    assert_eq!(r.code, 0, "check failed:\n{}", r.stderr);
    for needle in [
        "package \"pyodide\" imports node:fs dynamically",
        "unbound Node global \"process\" in a dependency",
        "unbound Node global \"__dirname\" in a dependency",
    ] {
        assert!(r.stderr.contains(needle), "no {needle:?} in:\n{}", r.stderr);
    }
    // pyodide.asm.mjs is one 1.25 MB line. Snippets are cut around the
    // column, so ~70 warnings stay readable (this was 50 MB).
    assert!(
        r.stderr.len() < 64 * 1024,
        "{} bytes of stderr",
        r.stderr.len()
    );
}

#[test]
fn the_bundle_has_the_emscripten_module_and_no_import_meta() {
    let dir = npm_ci();
    let out = tempfile::tempdir().unwrap();
    let sugar = out.path().join("pyodide.sugar");
    let r = sugarbun(
        &["bundle", "pyodide.ts", "-o", sugar.to_str().unwrap()],
        &dir,
        &[],
    );
    assert_eq!(r.code, 0, "bundle failed:\n{}", r.stderr);
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&sugar).unwrap()).unwrap();
    let code = artifact["code"].as_str().unwrap();
    assert!(
        code.contains("_createPyodideModule"),
        "the asm module is not bundled"
    );
    assert!(
        !code.contains("import.meta"),
        "import.meta left in a classic script"
    );
}

#[test]
fn live_pandas_time_series() {
    if std::env::var_os("SKIP_NETWORK_TESTS").is_some() {
        eprintln!("skipping live_pandas_time_series: SKIP_NETWORK_TESTS is set");
        return;
    }
    let dir = npm_ci();
    let code = std::fs::read_to_string(dir.join("timeseries.py")).unwrap();
    let args = format!("--args={}", serde_json::json!({ "code": code }));
    let r = sugarbun(
        &[
            "run",
            "pyodide.ts",
            "--allow-net=cdn.jsdelivr.net",
            "--max-body-mb=32",
            "--memory-mb=512",
            "--timeout-s=120",
            &args,
        ],
        &dir,
        &[],
    );
    let v = r.json();
    assert_eq!(v["result"]["rows"], 5, "{v}\n{}", r.stderr);
    let stdout = v["stdout"].as_str().unwrap();
    // Seeded, so the 5-minute resample of 100 random seconds is fixed.
    assert!(stdout.starts_with("2012-01-01    24153\n"), "{stdout}");
    assert!(
        stdout.contains("2012-03-05 19:00:00-05:00    0.248531"),
        "{stdout}"
    );
    assert!(r.stderr.contains("Loaded numpy, pandas"), "{}", r.stderr);
}
